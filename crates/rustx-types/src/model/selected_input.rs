//! Persistent ordered input using a skew-binary append forest.
//! A leaf is an occurrence, not an identity set.
mod history;
use history::{BorrowedBodies, HistoryStorage, StoredBody};
use std::ops::{Index, IndexMut};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use super::input::ModelInputMessage;
use super::projected::{CanonicalMessageRef, FrozenModelInput};
use crate::message::types::MessageBlock;
use rustx_identity::ConversationId;

#[cfg(any(test, feature = "test-fixtures"))]
thread_local! {
    static NODE_WORK: std::cell::Cell<(usize, usize, usize, usize)> = const { std::cell::Cell::new((0,0,0,0)) };
    static READ_SCOPE_DEPTH:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
    pub static ACTUAL_VISITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
    static PREPARATION_VISITS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
    static MATERIALIZED_ITEMS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
    static PREFIX_WORK: std::cell::Cell<(usize,usize)> = const {std::cell::Cell::new((0,0))};
}
#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_node_work() -> (usize, usize, usize, usize) {
    NODE_WORK.with(|n| n.replace((0, 0, 0, 0)))
}
#[cfg(any(test, feature = "test-fixtures"))]
pub struct PreparationReads(Option<usize>);
#[cfg(any(test, feature = "test-fixtures"))]
impl PreparationReads {
    #[must_use]
    pub fn new() -> Self {
        let outermost = READ_SCOPE_DEPTH.with(|depth| {
            let previous = depth.get();
            depth.set(previous + 1);
            previous == 0
        });
        Self(outermost.then(|| ACTUAL_VISITS.with(std::cell::Cell::get)))
    }
}
#[cfg(any(test, feature = "test-fixtures"))]
impl Default for PreparationReads {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(any(test, feature = "test-fixtures"))]
impl Drop for PreparationReads {
    fn drop(&mut self) {
        READ_SCOPE_DEPTH.with(|depth| depth.set(depth.get() - 1));
        if let Some(start) = self.0 {
            let visits = ACTUAL_VISITS.with(std::cell::Cell::get) - start;
            PREPARATION_VISITS.with(|work| work.set(work.get() + visits));
            crate::agent::execution::attribution::record_native(
                crate::agent::execution::attribution::NativeWork {
                    preparation_items: visits as u64,
                    ..Default::default()
                },
            );
        }
    }
}
#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_preparation_visits() -> usize {
    PREPARATION_VISITS.with(|work| work.replace(0))
}
#[cfg(any(test, feature = "issue-387-profile", feature = "test-fixtures"))]
fn record_actual_visit() {
    #[cfg(any(test, feature = "test-fixtures"))]
    ACTUAL_VISITS.with(|work| work.set(work.get() + 1));
    #[cfg(feature = "issue-387-profile")]
    crate::model::adapter::profile::borrowed_visit();
}
#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_materialized_items() -> usize {
    MATERIALIZED_ITEMS.with(|work| work.replace(0))
}
#[cfg(any(test, feature = "test-fixtures"))]
fn record_value(_value: &ModelInputMessage, old: bool) {
    if old {
        MATERIALIZED_ITEMS.with(|work| work.set(work.get() + 1));
    }
    crate::agent::execution::attribution::record_native(
        crate::agent::execution::attribution::NativeWork {
            old_items: u64::from(old),
            new_items: u64::from(!old),
            ..Default::default()
        },
    );
}
#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_prefix_work() -> (usize, usize) {
    PREFIX_WORK.with(|work| work.replace((0, 0)))
}
#[cfg(any(test, feature = "test-fixtures"))]
impl SelectedModelInput {
    /// Test seam: expose the shared manifest for work-bound assertions.
    #[must_use]
    pub fn manifest(&self) -> &SelectedInputManifest {
        &self.0
    }
}
#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_hash_work() -> (usize, usize) {
    crate::model::hash_work::take()
}
#[cfg(any(test, feature = "test-fixtures"))]
fn record_node_work(kind: usize) {
    NODE_WORK.with(|n| {
        let mut a = n.get();
        match kind {
            0 => a.0 += 1,
            1 => a.1 += 1,
            2 => a.2 += 1,
            _ => a.3 += 1,
        }
        n.set(a);
    });
}

#[derive(Debug)]
pub struct InputNode {
    pub kind: InputNodeKind,
    pub actual: Option<Arc<ModelInputMessage>>,
    stored: Option<Arc<StoredBody>>,
    pub count: usize,
    pub height: u8,
    // A complete skew tree has 2^k-1 occurrences; other nodes link the forest.
    skew: bool,
    pub frozen_count: usize,
    metrics: OnceLock<InputMetrics>,
    pub digest: OnceLock<[u8; 32]>,
    pub budget: OnceLock<Result<usize, ()>>,
}
#[derive(Debug, Clone)]
pub enum InputNodeKind {
    Leaf(Option<Box<FrozenModelInput>>),
    Branch {
        left: Arc<InputNode>,
        right: Arc<InputNode>,
    },
}
impl Clone for InputNode {
    fn clone(&self) -> Self {
        #[cfg(any(test, feature = "test-fixtures"))]
        record_node_work(if matches!(self.kind, InputNodeKind::Leaf(_)) {
            2
        } else {
            3
        });
        Self {
            kind: self.kind.clone(),
            actual: self.actual.clone(),
            stored: self.stored.clone(),
            count: self.count,
            height: self.height,
            skew: self.skew,
            frozen_count: self.frozen_count,
            metrics: OnceLock::new(),
            digest: OnceLock::new(),
            budget: OnceLock::new(),
        }
    }
}
#[derive(Debug, Clone, Copy, Default)]
struct InputMetrics {
    visible: Option<u64>,
    request_only: usize,
    media: usize,
    tool_relationships: usize,
}
impl InputMetrics {
    fn empty() -> Self {
        Self {
            visible: Some(0),
            request_only: 0,
            media: 0,
            tool_relationships: 0,
        }
    }
    fn add(self, other: Self) -> Option<Self> {
        Some(Self {
            visible: self
                .visible
                .zip(other.visible)
                .and_then(|(a, b)| a.checked_add(b)),
            request_only: self.request_only.checked_add(other.request_only)?,
            media: self.media.checked_add(other.media)?,
            tool_relationships: self
                .tool_relationships
                .checked_add(other.tool_relationships)?,
        })
    }
}
fn node_metrics(node: &InputNode) -> InputMetrics {
    *node.metrics.get_or_init(|| match &node.kind {
        InputNodeKind::Branch { left, right } => node_metrics(left)
            .add(node_metrics(right))
            .expect("bounded native input metrics"),
        InputNodeKind::Leaf(_) => {
            #[cfg(any(test, feature = "issue-387-profile", feature = "test-fixtures"))]
            record_actual_visit();
            let lease = node.lease().expect("materialized model input");
            let message = lease.as_ref();
            let visible = crate::context::tokens::model_visible_item_bytes(message);
            let media = match message.view() {
                super::projected::ModelMessageView::User(content) => {
                    usize::from(content.iter().any(|block| {
                        matches!(
                            block,
                            crate::message::types::UserContentBlock::Image(_)
                                | crate::message::types::UserContentBlock::UploadedFile(_)
                        )
                    }))
                }
                super::projected::ModelMessageView::Assistant(content) => {
                    usize::from(content.iter().any(|block| {
                        matches!(
                            block,
                            crate::message::types::AssistantContentBlock::Image(_)
                        )
                    }))
                }
                super::projected::ModelMessageView::Tool(_, result) => {
                    usize::from(result.content.iter().any(|block| {
                        matches!(block, crate::tools::types::ToolResultContent::Image(_))
                    }))
                }
                super::projected::ModelMessageView::RequestOnly(_) => 0,
            };
            let tool_relationships = match message.view() {
                super::projected::ModelMessageView::Assistant(content) => content
                    .iter()
                    .filter(|block| {
                        matches!(
                            block,
                            crate::message::types::AssistantContentBlock::ToolCall(_)
                        )
                    })
                    .count(),
                super::projected::ModelMessageView::Tool(_, _) => 1,
                _ => 0,
            };
            InputMetrics {
                visible,
                request_only: usize::from(matches!(message, ModelInputMessage::RequestOnly(_))),
                media,
                tool_relationships,
            }
        }
    })
}
fn range_metrics(node: Option<&Arc<InputNode>>, start: usize, end: usize) -> Option<InputMetrics> {
    if start == end {
        return Some(InputMetrics::empty());
    }
    let node = node?;
    if start == 0 && end == node.count {
        return Some(node_metrics(node));
    }
    let InputNodeKind::Branch { left, right } = &node.kind else {
        return None;
    };
    let a = range_metrics(Some(left), start.min(left.count), end.min(left.count))?;
    let b = range_metrics(
        Some(right),
        start.saturating_sub(left.count),
        end.saturating_sub(left.count),
    )?;
    a.add(b)
}
fn select_range(node: &Arc<InputNode>, start: usize, end: usize) -> Option<Arc<InputNode>> {
    if start == end {
        return None;
    }
    if start == 0 && end == node.count {
        return Some(node.clone());
    }
    let InputNodeKind::Branch { left, right } = &node.kind else {
        unreachable!()
    };
    match (
        select_range(left, start.min(left.count), end.min(left.count)),
        select_range(
            right,
            start.saturating_sub(left.count),
            end.saturating_sub(left.count),
        ),
    ) {
        (Some(a), Some(b)) => Some(InputNode::join(a, b)),
        (a, None) => a,
        (None, b) => b,
    }
}
#[derive(Clone, Copy)]
enum PrefixEvidence {
    Value,
    Owner,
    Frozen,
}

fn prefix_equal(
    current: Option<&Arc<InputNode>>,
    measured: Option<&Arc<InputNode>>,
    count: usize,
    evidence: PrefixEvidence,
) -> bool {
    if count == 0 {
        return true;
    }
    let (Some(current), Some(measured)) = (current, measured) else {
        return false;
    };
    let mut a = vec![current.as_ref()];
    let mut b = vec![measured.as_ref()];
    let mut remaining = count;
    while remaining > 0 {
        #[cfg(any(test, feature = "test-fixtures"))]
        PREFIX_WORK.with(|work| {
            let (nodes, leaves) = work.get();
            work.set((nodes + 1, leaves));
        });
        let (Some(x), Some(y)) = (a.pop(), b.pop()) else {
            return false;
        };
        if std::ptr::eq(x, y) && x.count <= remaining {
            remaining -= x.count;
            continue;
        }
        if x.count == 1 && y.count == 1 {
            #[cfg(any(test, feature = "issue-387-profile", feature = "test-fixtures"))]
            if matches!(evidence, PrefixEvidence::Value) {
                record_actual_visit();
                record_actual_visit();
            }
            #[cfg(any(test, feature = "test-fixtures"))]
            PREFIX_WORK.with(|work| {
                let (nodes, leaves) = work.get();
                work.set((nodes, leaves + 1));
            });
            let same_owner = || {
                matches!((&x.actual, &y.actual), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
                    || matches!((&x.stored, &y.stored), (Some(a), Some(b)) if Arc::ptr_eq(a,b))
            };
            let equal = match evidence {
                PrefixEvidence::Value => {
                    same_owner() || matches!((x.lease(),y.lease()),(Ok(a),Ok(b)) if a == b)
                }
                PrefixEvidence::Owner => same_owner(),
                PrefixEvidence::Frozen => match (x.frozen_input(), y.frozen_input()) {
                    (Some(FrozenModelInput::Original(a)), Some(FrozenModelInput::Original(b))) => {
                        a == b
                    }
                    (Some(FrozenModelInput::Derived(_)), Some(FrozenModelInput::Derived(_)))
                    | (
                        Some(FrozenModelInput::RequestOnly(_)),
                        Some(FrozenModelInput::RequestOnly(_)),
                    ) => same_owner(),
                    _ => false,
                },
            };
            if !equal {
                return false;
            }
            remaining -= 1;
            continue;
        }
        if x.count >= y.count {
            match &x.kind {
                InputNodeKind::Branch { left, right } => {
                    a.push(right);
                    a.push(left);
                }
                InputNodeKind::Leaf(_) => a.push(x),
            }
        } else {
            a.push(x);
        }
        if y.count >= x.count {
            match &y.kind {
                InputNodeKind::Branch { left, right } => {
                    b.push(right);
                    b.push(left);
                }
                InputNodeKind::Leaf(_) => b.push(y),
            }
        } else {
            b.push(y);
        }
    }
    true
}
impl InputNode {
    fn frozen_input(&self) -> Option<&FrozenModelInput> {
        match &self.kind {
            InputNodeKind::Leaf(value) => value.as_deref(),
            InputNodeKind::Branch { .. } => None,
        }
    }

    pub(super) fn cached_metrics_confirm_all_media(
        &self,
        check: &impl Fn(&ModelInputMessage) -> bool,
    ) -> bool {
        let Some(metrics) = self.metrics.get() else {
            return false;
        };
        if metrics.media == 0 {
            return true;
        }
        match &self.kind {
            InputNodeKind::Leaf(_) => self.lease().is_ok_and(|value| check(&value)),
            InputNodeKind::Branch { left, right } => {
                left.cached_metrics_confirm_all_media(check)
                    && right.cached_metrics_confirm_all_media(check)
            }
        }
    }

    fn actual_leaf(value: ModelInputMessage) -> Arc<Self> {
        #[cfg(any(test, feature = "test-fixtures"))]
        record_value(&value, false);
        #[cfg(any(test, feature = "test-fixtures"))]
        record_node_work(0);
        Arc::new(Self {
            kind: InputNodeKind::Leaf(None),
            actual: Some(Arc::new(value)),
            stored: None,
            count: 1,
            height: 1,
            skew: true,
            frozen_count: 0,
            metrics: OnceLock::new(),
            digest: OnceLock::new(),
            budget: OnceLock::new(),
        })
    }
    fn leaf(value: FrozenModelInput, actual: Option<Arc<ModelInputMessage>>) -> Arc<Self> {
        #[cfg(test)]
        if let Some(actual) = &actual {
            record_value(actual, false);
        }
        #[cfg(any(test, feature = "test-fixtures"))]
        record_node_work(0);
        Arc::new(Self {
            kind: InputNodeKind::Leaf(Some(Box::new(value))),
            actual,
            stored: None,
            count: 1,
            height: 1,
            skew: true,
            frozen_count: 1,
            metrics: OnceLock::new(),
            digest: OnceLock::new(),
            budget: OnceLock::new(),
        })
    }
    fn branch(left: Arc<Self>, right: Arc<Self>) -> Arc<Self> {
        #[cfg(any(test, feature = "test-fixtures"))]
        record_node_work(1);
        Arc::new(Self {
            count: left.count + right.count,
            height: 1 + left.height.max(right.height),
            skew: right.count == 1
                && matches!(&left.kind, InputNodeKind::Branch { left: a, right: b }
                    if a.skew && b.skew && a.count == b.count),
            frozen_count: left.frozen_count + right.frozen_count,
            metrics: OnceLock::new(),
            kind: InputNodeKind::Branch { left, right },
            actual: None,
            stored: None,
            digest: OnceLock::new(),
            budget: OnceLock::new(),
        })
    }
    /// Reverse of Okasaki's skew-binary cons: at most one carry, hence at
    /// most three new branches, even when every historical root is retained.
    /// The binary encoding preserves the existing ordered occurrence reader.
    fn append(root: Arc<Self>, leaf: Arc<Self>) -> Arc<Self> {
        if !root.skew
            && let InputNodeKind::Branch { left, right } = &root.kind
            && right.skew
        {
            if left.skew && left.count == right.count {
                return Self::branch(root, leaf);
            }
            if !left.skew
                && let InputNodeKind::Branch {
                    left: rest,
                    right: previous,
                } = &left.kind
                && previous.skew
                && previous.count == right.count
            {
                let tree = Self::branch(Self::branch(previous.clone(), right.clone()), leaf);
                return Self::branch(rest.clone(), tree);
            }
        }
        Self::branch(root, leaf)
    }
    fn join(left: Arc<Self>, right: Arc<Self>) -> Arc<Self> {
        if left.height > right.height + 1 {
            let InputNodeKind::Branch { left: a, right: b } = &left.kind else {
                unreachable!()
            };
            let joined = Self::join(b.clone(), right);
            return Self::balance(a.clone(), joined);
        }
        if right.height > left.height + 1 {
            let InputNodeKind::Branch { left: a, right: b } = &right.kind else {
                unreachable!()
            };
            let joined = Self::join(left, a.clone());
            return Self::balance(joined, b.clone());
        }
        Self::branch(left, right)
    }
    fn balance(left: Arc<Self>, right: Arc<Self>) -> Arc<Self> {
        if left.height > right.height + 1 {
            let InputNodeKind::Branch { left: a, right: b } = &left.kind else {
                unreachable!()
            };
            if a.height >= b.height {
                return Self::branch(a.clone(), Self::branch(b.clone(), right));
            }
            let InputNodeKind::Branch { left: c, right: d } = &b.kind else {
                unreachable!()
            };
            return Self::branch(
                Self::branch(a.clone(), c.clone()),
                Self::branch(d.clone(), right),
            );
        }
        if right.height > left.height + 1 {
            let InputNodeKind::Branch { left: a, right: b } = &right.kind else {
                unreachable!()
            };
            if b.height >= a.height {
                return Self::branch(Self::branch(left, a.clone()), b.clone());
            }
            let InputNodeKind::Branch { left: c, right: d } = &a.kind else {
                unreachable!()
            };
            return Self::branch(
                Self::branch(left, c.clone()),
                Self::branch(d.clone(), b.clone()),
            );
        }
        Self::branch(left, right)
    }
    fn insert(node: &Arc<Self>, index: usize, value: FrozenModelInput) -> Arc<Self> {
        match &node.kind {
            InputNodeKind::Leaf(_) => {
                if index == 0 {
                    Self::join(Self::leaf(value, None), node.clone())
                } else {
                    Self::join(node.clone(), Self::leaf(value, None))
                }
            }
            InputNodeKind::Branch { left, right } => {
                if index < left.count {
                    Self::join(Self::insert(left, index, value), right.clone())
                } else {
                    Self::join(left.clone(), Self::insert(right, index - left.count, value))
                }
            }
        }
    }
    fn insert_leaf(node: &Arc<Self>, index: usize, leaf: Arc<Self>) -> Arc<Self> {
        match &node.kind {
            InputNodeKind::Leaf(_) => {
                if index == 0 {
                    Self::join(leaf, node.clone())
                } else {
                    Self::join(node.clone(), leaf)
                }
            }
            InputNodeKind::Branch { left, right } => {
                if index < left.count {
                    Self::join(Self::insert_leaf(left, index, leaf), right.clone())
                } else {
                    Self::join(
                        left.clone(),
                        Self::insert_leaf(right, index - left.count, leaf),
                    )
                }
            }
        }
    }
    fn replace(node: &Arc<Self>, index: usize, leaf: Arc<Self>) -> Arc<Self> {
        match &node.kind {
            InputNodeKind::Leaf(_) => leaf,
            InputNodeKind::Branch { left, right } => {
                if index < left.count {
                    Self::branch(Self::replace(left, index, leaf), right.clone())
                } else {
                    Self::branch(left.clone(), Self::replace(right, index - left.count, leaf))
                }
            }
        }
    }
    fn get(&self, index: usize) -> &FrozenModelInput {
        match &self.kind {
            InputNodeKind::Leaf(value) => value.as_deref().expect("native frozen input evidence"),
            InputNodeKind::Branch { left, right } => {
                if index < left.count {
                    left.get(index)
                } else {
                    right.get(index - left.count)
                }
            }
        }
    }
    fn get_mut(node: &mut Arc<Self>, index: usize) -> &mut FrozenModelInput {
        let node = Arc::make_mut(node);
        node.digest.take();
        node.budget.take();
        node.metrics.take();
        node.actual = None;
        node.stored = None;
        match &mut node.kind {
            InputNodeKind::Leaf(value) => {
                value.as_deref_mut().expect("native frozen input evidence")
            }
            InputNodeKind::Branch { left, right } => {
                if index < left.count {
                    Self::get_mut(left, index)
                } else {
                    Self::get_mut(right, index - left.count)
                }
            }
        }
    }
}

#[derive(Debug)]
pub struct SelectionOrigin {
    pub owner: u64,
    pub epoch: u64,
    pub cut: crate::context::resources::RequestHistoryCut,
    pub baseline: Option<Arc<InputNode>>,
}
#[derive(Debug, Clone)]
pub enum SelectionEdit {
    Append { index: usize, node: Arc<InputNode> },
}
/// Exact ordered frozen input with constant-allocation append and persistent edits.
/// Serialization retains the original logical flat-array representation.
#[derive(Debug, Clone, Default)]
pub struct SelectedInputManifest {
    pub root: Option<Arc<InputNode>>,
    semantic: Option<Sha256>,
    history: HistoryStorage,
    invalid_budget: bool,
    pub origin: Option<Arc<SelectionOrigin>>,
    pub edits: imbl::Vector<SelectionEdit>,
}
impl PartialEq for SelectedInputManifest {
    fn eq(&self, other: &Self) -> bool {
        match (&self.root, &other.root) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            _ => self.len() == other.len() && self.iter().eq(other.iter()),
        }
    }
}
impl SelectedInputManifest {
    /// Constructs a cold exact sequence from actual model input.
    #[must_use]
    pub fn from_messages<'a>(
        scope: &ConversationId,
        messages: impl IntoIterator<Item = &'a ModelInputMessage>,
    ) -> Self {
        let mut selected = Self {
            root: None,
            semantic: Some(Sha256::new()),
            history: HistoryStorage::default(),
            invalid_budget: false,
            origin: None,
            edits: imbl::Vector::new(),
        };
        for message in messages {
            selected = selected.append(scope, message);
        }
        selected
    }
    /// Appends one actual occurrence, retaining the certified unfinished SHA prefix.
    #[must_use]
    pub fn append(&self, scope: &ConversationId, message: &ModelInputMessage) -> Self {
        self.append_shared(scope, Arc::new(message.clone()))
    }
    /// Append a lease on one immutable body, without copying its content.
    #[must_use]
    pub fn append_shared(&self, scope: &ConversationId, message: Arc<ModelInputMessage>) -> Self {
        let mut selected = self.clone();
        if !admit_change(self, &message, None) {
            selected.invalid_budget = true;
            return selected;
        }
        selected.semantic.clone_from(&self.semantic);
        if let Some(sha) = &mut selected.semantic {
            crate::model::types::append_semantic_message(sha, &message);
        }
        let leaf = InputNode::leaf(freeze(scope, &message), Some(message));
        selected.append_leaf(leaf);
        selected
    }
    /// Freeze one validated history occurrence. Keep small histories hot and
    /// store additional canonical bodies on disk before publishing their leaf.
    pub fn append_history(
        &mut self,
        scope: &ConversationId,
        value: Arc<ModelInputMessage>,
    ) -> std::io::Result<()> {
        let ModelInputMessage::Canonical(message) = value.as_ref() else {
            // A checkpoint can cover more Derived bytes than one frozen request.
            if let Some(sha) = &mut self.semantic {
                crate::model::types::append_semantic_message(sha, &value);
            }
            self.append_leaf(InputNode::leaf(freeze(scope, &value), Some(value)));
            return Ok(());
        };
        let (length, digest) = super::projected::canonical_body_identity(message);
        let stored = self.history.admit(message, length)?;
        let reference = CanonicalMessageRef {
            conversation_id: scope.clone(),
            message_id: message.id().clone(),
            content_digest: format!("{digest:x}"),
        };
        if let Some(sha) = &mut self.semantic {
            crate::model::types::append_semantic_message(sha, &value);
        }
        let mut leaf = InputNode::leaf(FrozenModelInput::Original(reference), Some(value));
        if stored.is_some() {
            node_metrics(&leaf);
            let node = Arc::get_mut(&mut leaf).expect("unpublished history leaf");
            node.stored = stored;
            node.actual = None;
        }
        self.append_leaf(leaf);
        Ok(())
    }
    /// Encoded canonical bytes admitted to the resident history working set.
    /// This excludes the manifest, Derived budget and caller-owned leases.
    #[must_use]
    pub fn resident_history_bytes(&self) -> usize {
        self.history.resident_bytes
    }
    fn append_leaf(&mut self, leaf: Arc<InputNode>) {
        let index = self.len();
        self.root = Some(self.root.take().map_or_else(
            || leaf.clone(),
            |root| InputNode::append(root, leaf.clone()),
        ));
        if self.origin.is_some() {
            self.edits
                .push_back(SelectionEdit::Append { index, node: leaf });
        }
    }
    /// Replaces one actual occurrence; semantic SHA is recomputed at final freeze.
    #[must_use]
    /// Replaces one selected occurrence.
    ///
    /// # Panics
    ///
    /// Panics if `index` is outside the selected sequence.
    pub fn replace(
        &self,
        scope: &ConversationId,
        index: usize,
        message: &ModelInputMessage,
    ) -> Self {
        let mut selected = self.clone();
        if !admit_change(self, message, Some(index)) {
            selected.invalid_budget = true;
            return selected;
        }
        assert!(index < self.len(), "native input replacement bounds");
        let leaf = InputNode::leaf(freeze(scope, message), Some(Arc::new(message.clone())));
        selected.root = Some(InputNode::replace(self.root.as_ref().unwrap(), index, leaf));
        selected.semantic = None;
        selected.origin = None;
        selected.edits.clear();
        selected
    }
    /// Inserts one actual occurrence at the producer's explicit insertion point.
    #[must_use]
    /// Inserts one selected occurrence.
    ///
    /// # Panics
    ///
    /// Panics if `index` is greater than the selected sequence length.
    pub fn insert(
        &self,
        scope: &ConversationId,
        index: usize,
        message: &ModelInputMessage,
    ) -> Self {
        assert!(index <= self.len(), "native input insertion bounds");
        if index == self.len() {
            return self.append(scope, message);
        }
        let mut selected = self.clone();
        if !admit_change(self, message, None) {
            selected.invalid_budget = true;
            return selected;
        }
        selected.root = Some(InputNode::insert(
            self.root.as_ref().unwrap(),
            index,
            freeze(scope, message),
        ));
        set_actual(
            selected.root.as_mut().unwrap(),
            index,
            Arc::new(message.clone()),
        );
        selected.origin = None;
        selected.edits.clear();
        selected.semantic = None;
        selected
    }
    /// Number of ordered occurrences.
    #[must_use]
    pub fn len(&self) -> usize {
        self.root.as_ref().map_or(0, |node| node.count)
    }
    /// Whether the selection is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }
    /// Borrows the exact frozen occurrence at its original rank.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&FrozenModelInput> {
        self.root
            .as_ref()
            .filter(|root| index < root.count)
            .map(|root| root.get(index))
    }
    /// Iterates the original occurrence order with depth-bounded traversal state.
    pub fn iter(&self) -> ManifestIter<'_> {
        ManifestIter {
            pending: self.root.iter().map(AsRef::as_ref).collect(),
            remaining: self.len(),
        }
    }
    /// Appends a frozen occurrence without a producer semantic certificate.
    pub fn push(&mut self, item: FrozenModelInput) {
        let leaf = InputNode::leaf(item, None);
        self.root = Some(self.root.take().map_or_else(
            || leaf.clone(),
            |root| InputNode::append(root, leaf.clone()),
        ));
        self.semantic = None;
        self.origin = None;
        self.edits.clear();
    }
    /// Clears all occurrences and certificates.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    #[must_use]
    pub fn semantic_digest(&self) -> Option<String> {
        self.semantic
            .as_ref()
            .map(|sha| format!("{:x}", sha.clone().finalize()))
    }
}
fn freeze(scope: &ConversationId, message: &ModelInputMessage) -> FrozenModelInput {
    match message {
        ModelInputMessage::Canonical(message) => {
            FrozenModelInput::Original(CanonicalMessageRef::of(scope, message))
        }
        ModelInputMessage::Derived(message) => FrozenModelInput::Derived(message.clone()),
        ModelInputMessage::RequestOnly(message) => FrozenModelInput::RequestOnly(message.clone()),
    }
}
impl Index<usize> for SelectedInputManifest {
    type Output = FrozenModelInput;
    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("native input index")
    }
}
impl IndexMut<usize> for SelectedInputManifest {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        assert!(index < self.len(), "native input index");
        self.semantic = None;
        self.origin = None;
        self.edits.clear();
        InputNode::get_mut(self.root.as_mut().unwrap(), index)
    }
}
/// Ordered iterator over an immutable native selection.
pub struct ManifestIter<'a> {
    pending: Vec<&'a InputNode>,
    remaining: usize,
}
impl<'a> Iterator for ManifestIter<'a> {
    type Item = &'a FrozenModelInput;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match &self.pending.pop()?.kind {
                InputNodeKind::Leaf(value) => {
                    self.remaining -= 1;
                    return Some(value.as_deref().expect("native frozen input evidence"));
                }
                InputNodeKind::Branch { left, right } => {
                    self.pending.push(right);
                    self.pending.push(left);
                }
            }
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for ManifestIter<'_> {}
impl<'a> IntoIterator for &'a SelectedInputManifest {
    type Item = &'a FrozenModelInput;
    type IntoIter = ManifestIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl FromIterator<FrozenModelInput> for SelectedInputManifest {
    fn from_iter<T: IntoIterator<Item = FrozenModelInput>>(iter: T) -> Self {
        let mut selected = Self::default();
        for item in iter {
            selected.push(item);
        }
        selected
    }
}
impl Serialize for SelectedInputManifest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}
impl<'de> Deserialize<'de> for SelectedInputManifest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Vec::<FrozenModelInput>::deserialize(deserializer)?
            .into_iter()
            .collect())
    }
}

fn set_actual(node: &mut Arc<InputNode>, index: usize, value: Arc<ModelInputMessage>) {
    let node = Arc::make_mut(node);
    match &mut node.kind {
        InputNodeKind::Leaf(_) => node.actual = Some(value),
        InputNodeKind::Branch { left, right } => {
            if index < left.count {
                set_actual(left, index, value);
            } else {
                set_actual(right, index - left.count, value);
            }
        }
    }
}
fn actual_leaf(node: &InputNode, index: usize) -> &InputNode {
    match &node.kind {
        InputNodeKind::Leaf(_) => node,
        InputNodeKind::Branch { left, right } => {
            if index < left.count {
                actual_leaf(left, index)
            } else {
                actual_leaf(right, index - left.count)
            }
        }
    }
}
/// Positions of every occurrence derived from one produced message, carried
/// forward across immutable input appends so continuation validation only
/// touches the appended suffix.
#[derive(Default)]
struct ContinuationIndex {
    prefix: crate::model::adapter::correlation::Prefix,
    positions: imbl::HashMap<crate::runtime::identity::MessageId, imbl::Vector<usize>>,
}
/// Incremental SHA-256 of the semantic encoding, carried forward across
/// appends instead of rehashing the covered prefix.
#[derive(Default)]
struct SemanticPrefix {
    prefix: crate::model::adapter::correlation::Prefix,
    sha: Sha256,
}
/// Provider-independent incremental state carried by a selected input's
/// lineage (`range`, `messages_with_preparation`): the continuation candidate
/// index and incremental semantic prefix digest shared by runtime, durable and
/// adapter validation, plus the engine-owned transient request cache.
#[derive(Default)]
pub struct InputPreparation {
    continuation: ContinuationIndex,
    semantic: SemanticPrefix,
    /// Provider-specific request state owned by the engine adapter.
    pub engine: Option<Box<dyn std::any::Any + Send>>,
}
impl std::fmt::Debug for InputPreparation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputPreparation")
            .field("covered_items", &self.continuation.prefix.len())
            .finish_non_exhaustive()
    }
}
/// Shared materialized view of the same ordered occurrence nodes.
/// Cold provider requests may own actual-only leaves; native persistence requires
/// their explicit scoped freeze before accepting them as immutable evidence.
#[derive(Debug, Clone, Default)]
pub struct SelectedModelInput(
    pub(crate) SelectedInputManifest,
    Arc<Mutex<InputPreparation>>,
    BorrowedBodies,
);
impl SelectedModelInput {
    #[must_use]
    pub fn into_manifest(self) -> SelectedInputManifest {
        self.0
    }
}
impl PartialEq for SelectedModelInput {
    fn eq(&self, other: &Self) -> bool {
        self.same_input(other)
    }
}
impl SelectedModelInput {
    #[must_use]
    pub fn preparation(&self) -> &Arc<Mutex<InputPreparation>> {
        &self.1
    }

    /// Model positions whose canonical identity is produced by `id`.
    pub(crate) fn continuation_candidates(
        &self,
        id: &crate::runtime::identity::MessageId,
    ) -> imbl::Vector<usize> {
        let mut preparation = self.1.lock().expect("input preparation cache");
        let cache = &mut preparation.continuation;
        if !cache.prefix.matches(self) {
            *cache = ContinuationIndex::default();
        }
        for (index, message) in self
            .range(cache.prefix.len()..self.len())
            .shared_iter()
            .enumerate()
        {
            let index = index + cache.prefix.len();
            let message = message.as_ref();
            if let Some(canonical) = message.canonical_id() {
                cache
                    .positions
                    .entry(canonical.clone())
                    .or_default()
                    .push_back(index);
            }
            if let ModelInputMessage::Derived(derived) = message {
                // Sources are evidence, not identity: one occurrence may cite
                // the same source repeatedly. Register each (id, position)
                // pair once; two distinct occurrences still read as ambiguous.
                for source in &derived.sources {
                    let entry = cache
                        .positions
                        .entry(source.message_id.clone())
                        .or_default();
                    if entry.back() != Some(&index) {
                        entry.push_back(index);
                    }
                }
            }
        }
        cache.prefix = crate::model::adapter::correlation::Prefix::capture(self);
        cache.positions.get(id).cloned().unwrap_or_default()
    }

    /// SHA-256 of the semantic encoding of the first `count` items.
    #[must_use]
    pub(crate) fn prefix_semantic_fingerprint(&self, count: usize) -> String {
        let prefix = self.range(0..count);
        let mut preparation = self.1.lock().expect("input preparation cache");
        let cache = &mut preparation.semantic;
        if !cache.prefix.matches(&prefix) {
            *cache = SemanticPrefix::default();
        }
        for message in prefix.range(cache.prefix.len()..prefix.len()).shared_iter() {
            crate::model::types::append_semantic_message(&mut cache.sha, &message);
        }
        cache.prefix = crate::model::adapter::correlation::Prefix::capture(&prefix);
        format!("{:x}", cache.sha.clone().finalize())
    }

    /// Lease one exact actual allocation from this immutable selection.
    #[cfg(any(test, feature = "test-fixtures"))]
    #[must_use]
    pub fn shared(&self, index: usize) -> Arc<ModelInputMessage> {
        assert!(index < self.len(), "native input index");
        self.try_shared(index).expect("read selected history body")
    }
    /// Inspect original occurrence identities without resolving their bodies.
    pub fn canonical_ids(
        &self,
    ) -> impl Iterator<Item = Option<&crate::runtime::identity::MessageId>> {
        let mut pending = self.0.root.iter().map(Arc::as_ref).collect::<Vec<_>>();
        std::iter::from_fn(move || {
            let leaf = next_model_leaf(&mut pending, false)?;
            Some(match leaf.frozen_input() {
                Some(FrozenModelInput::Original(reference)) => Some(&reference.message_id),
                _ => leaf
                    .actual
                    .as_deref()
                    .and_then(ModelInputMessage::canonical_id),
            })
        })
    }
    #[must_use]
    pub fn canonical_position(&self, id: &crate::runtime::identity::MessageId) -> Option<usize> {
        self.canonical_ids()
            .position(|candidate| candidate == Some(id))
    }
    /// Read one occurrence without pinning the decoded value in a shared root.
    pub fn try_shared(&self, index: usize) -> std::io::Result<Arc<ModelInputMessage>> {
        let root = self
            .0
            .root
            .as_ref()
            .filter(|node| index < node.count)
            .ok_or_else(|| std::io::Error::other("selected history index out of bounds"))?;
        actual_leaf(root, index).lease()
    }
    /// Traverse with only the current decoded body and a depth-bounded stack.
    pub fn try_shared_iter(
        &self,
    ) -> impl Iterator<Item = std::io::Result<Arc<ModelInputMessage>>> + '_ {
        let mut pending = self.0.root.iter().map(Arc::as_ref).collect::<Vec<_>>();
        std::iter::from_fn(move || next_model_leaf(&mut pending, false).map(InputNode::lease))
    }
    pub fn shared_iter(&self) -> impl Iterator<Item = Arc<ModelInputMessage>> + '_ {
        self.try_shared_iter()
            .map(|value| value.expect("read selected history body"))
    }
    /// Original ranks that contain media, skipping immutable media-free subtrees.
    #[must_use]
    pub fn media_indices(&self) -> Vec<usize> {
        fn visit(node: &InputNode, base: usize, output: &mut Vec<usize>) {
            if node_metrics(node).media == 0 {
                return;
            }
            match &node.kind {
                InputNodeKind::Leaf(_) => output.push(base),
                InputNodeKind::Branch { left, right } => {
                    visit(left, base, output);
                    visit(right, base + left.count, output);
                }
            }
        }
        let mut output = Vec::new();
        if let Some(root) = &self.0.root {
            visit(root, 0, &mut output);
        }
        output
    }
    #[must_use]
    pub fn has_tool_relationships(&self) -> bool {
        self.0
            .root
            .as_ref()
            .is_some_and(|node| node_metrics(node).tool_relationships > 0)
    }
    /// Native relationship validation survives only a certified unchanged prefix
    /// followed by the actual producer's new canonical Context messages.
    #[must_use]
    pub fn follows_native_history(&self, history: &SelectedInputManifest) -> bool {
        let (Some(selected), Some(baseline)) = (&self.0.origin, &history.origin) else {
            return false;
        };
        if !Arc::ptr_eq(selected, baseline) || !history.edits.is_empty() {
            return false;
        }
        let mut expected = history.len();
        for edit in &self.0.edits {
            let SelectionEdit::Append { index, node } = edit;
            if *index != expected
                || !matches!(node.actual.as_deref(),Some(ModelInputMessage::Canonical(crate::message::types::MessageBlock::User(user))) if matches!(user.kind,crate::message::types::InboundKind::Context(_)))
            {
                return false;
            }
            expected += 1;
        }
        expected == self.len()
    }
    /// Adds genuine scoped immutable evidence to a cold actual-only input.
    #[must_use]
    pub fn freeze(&self, scope: &ConversationId) -> SelectedInputManifest {
        fn bind(node: &Arc<InputNode>, scope: &ConversationId) -> Arc<InputNode> {
            if node.frozen_count == node.count {
                return node.clone();
            }
            match &node.kind {
                InputNodeKind::Leaf(_) => InputNode::leaf(
                    freeze(scope, node.actual.as_deref().expect("actual input")),
                    node.actual.clone(),
                ),
                InputNodeKind::Branch { left, right } => {
                    InputNode::branch(bind(left, scope), bind(right, scope))
                }
            }
        }
        SelectedInputManifest {
            root: self.0.root.as_ref().map(|node| bind(node, scope)),
            history: self.0.history.clone(),
            semantic: None,
            invalid_budget: false,
            origin: None,
            edits: imbl::Vector::new(),
        }
    }
    /// Borrows ordered values, pinning spilled bodies in this view. Use
    /// `try_shared_iter` for a scan that releases bodies as it advances.
    pub fn iter(&self) -> ModelManifestIter<'_> {
        ModelManifestIter {
            pending: self.0.root.iter().map(AsRef::as_ref).collect(),
            back_pending: self.0.root.iter().map(AsRef::as_ref).collect(),
            remaining: self.len(),
            reverse: false,
            borrowed: &self.2,
            len: self.len(),
            front: 0,
        }
    }
    /// Borrows newest first. Like indexing, this pins spilled values for the
    /// lifetime of this view. Use `try_shared_iter` for full history scans.
    pub fn iter_rev(&self) -> ModelManifestIter<'_> {
        ModelManifestIter {
            pending: self.0.root.iter().map(AsRef::as_ref).collect(),
            back_pending: self.0.root.iter().map(AsRef::as_ref).collect(),
            remaining: self.len(),
            reverse: true,
            borrowed: &self.2,
            len: self.len(),
            front: 0,
        }
    }
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&ModelInputMessage> {
        self.0
            .root
            .as_ref()
            .filter(|root| index < root.count)
            .map(|root| {
                #[cfg(any(test, feature = "issue-387-profile", feature = "test-fixtures"))]
                record_actual_visit();
                self.2.get(actual_leaf(root, index), index, self.len())
            })
    }
    /// Borrows mutable actual values, revoking affected frozen evidence.
    pub fn iter_mut(&mut self) -> ModelManifestIterMut<'_> {
        self.2 = BorrowedBodies::default();
        self.0.semantic = None;
        self.0.origin = None;
        self.0.edits.clear();
        let remaining = self.len();
        ModelManifestIterMut {
            remaining,
            pending: self
                .0
                .root
                .as_mut()
                .map(Arc::make_mut)
                .into_iter()
                .collect(),
        }
    }
    /// Explicit complete disclosure for slice-based external consumers.
    #[must_use]
    pub fn to_vec(&self) -> Vec<ModelInputMessage> {
        self.clone().into_iter().collect()
    }
    /// Appends an actual value, without manufacturing frozen provenance.
    pub fn push(&mut self, value: ModelInputMessage) {
        self.2 = BorrowedBodies::default();
        let leaf = InputNode::actual_leaf(value);
        self.0.root = Some(self.0.root.take().map_or_else(
            || leaf.clone(),
            |root| InputNode::append(root, leaf.clone()),
        ));
        self.0.semantic = None;
        self.0.origin = None;
        self.0.edits.clear();
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Replaces one actual item; native evidence is reacquired only by scoped freeze.
    /// # Panics
    /// Panics when `index` is outside this input.
    pub fn replace(&mut self, index: usize, value: ModelInputMessage) {
        self.2 = BorrowedBodies::default();
        assert!(index < self.len(), "model input replacement bounds");
        self.0.root = Some(InputNode::replace(
            self.0.root.as_ref().unwrap(),
            index,
            InputNode::actual_leaf(value),
        ));
        self.0.semantic = None;
        self.0.origin = None;
        self.0.edits.clear();
    }
    #[must_use]
    pub fn first(&self) -> Option<&ModelInputMessage> {
        self.get(0)
    }
    #[must_use]
    pub fn last(&self) -> Option<&ModelInputMessage> {
        self.len().checked_sub(1).and_then(|index| self.get(index))
    }
    /// Inserts a cold actual occurrence without inventing immutable evidence.
    /// # Panics
    /// Panics when `index` exceeds this input's length.
    pub fn insert(&mut self, index: usize, value: ModelInputMessage) {
        self.2 = BorrowedBodies::default();
        assert!(index <= self.len(), "model input insertion bounds");
        if index == self.len() {
            self.push(value);
            return;
        }
        self.0.root = Some(InputNode::insert_leaf(
            self.0.root.as_ref().unwrap(),
            index,
            InputNode::actual_leaf(value),
        ));
        self.0.semantic = None;
        self.0.origin = None;
        self.0.edits.clear();
    }
    /// Exact established flat semantic SHA; immutable native prefixes retain its state.
    #[must_use]
    pub fn semantic_fingerprint(&self) -> String {
        self.0
            .semantic_digest()
            .unwrap_or_else(|| self.prefix_semantic_fingerprint(self.len()))
    }
    /// Exact same ordered actual input, skipping shared immutable subtrees.
    #[must_use]
    pub fn same_input(&self, other: &Self) -> bool {
        self.len() == other.len() && self.covers_prefix(other)
    }
    /// True when `other` is an exact ordered prefix of this input.
    #[must_use]
    pub fn covers_prefix(&self, other: &Self) -> bool {
        other.len() <= self.len()
            && prefix_equal(
                self.0.root.as_ref(),
                other.0.root.as_ref(),
                other.len(),
                PrefixEvidence::Value,
            )
    }
    /// Wire certificates require shared immutable owners. Value equality alone
    /// does not distinguish JSON numbers such as -0.0 and 0.0.
    #[must_use]
    pub fn shares_prefix(&self, root: Option<&Arc<InputNode>>) -> bool {
        let count = root.map_or(0, |node| node.count);
        count <= self.len()
            && prefix_equal(self.0.root.as_ref(), root, count, PrefixEvidence::Owner)
    }
    /// Borrows a persistent selected interval.
    /// # Panics
    /// Panics for invalid interval bounds.
    #[must_use]
    pub fn range(&self, range: std::ops::Range<usize>) -> Self {
        assert!(
            range.start <= range.end && range.end <= self.len(),
            "model input range bounds"
        );
        Self(
            SelectedInputManifest {
                root: self
                    .0
                    .root
                    .as_ref()
                    .and_then(|node| select_range(node, range.start, range.end)),
                history: self.0.history.clone(),
                semantic: None,
                invalid_budget: false,
                origin: None,
                edits: imbl::Vector::new(),
            },
            self.1.clone(),
            BorrowedBodies::default(),
        )
    }
    /// Exact model-visible JSON array bytes, without constructing the array.
    #[must_use]
    pub fn visible_bytes(&self, range: std::ops::Range<usize>) -> Option<u64> {
        let count = range.end.checked_sub(range.start)?;
        if range.end > self.len() {
            return None;
        }
        let total = range_metrics(self.0.root.as_ref(), range.start, range.end)?.visible?;
        total
            .checked_add(2)?
            .checked_add(u64::try_from(count.saturating_sub(1)).ok()?)
    }
    #[must_use]
    pub fn has_request_only(&self) -> bool {
        self.0
            .root
            .as_ref()
            .is_some_and(|node| node_metrics(node).request_only > 0)
    }
    #[must_use]
    pub fn has_media(&self) -> bool {
        self.0
            .root
            .as_ref()
            .is_some_and(|node| node_metrics(node).media > 0)
    }
}
impl From<Vec<ModelInputMessage>> for SelectedModelInput {
    fn from(values: Vec<ModelInputMessage>) -> Self {
        values.into_iter().collect()
    }
}
impl FromIterator<ModelInputMessage> for SelectedModelInput {
    fn from_iter<T: IntoIterator<Item = ModelInputMessage>>(values: T) -> Self {
        let mut selected = Self::default();
        for value in values {
            selected.push(value);
        }
        selected
    }
}
impl Extend<ModelInputMessage> for SelectedModelInput {
    fn extend<T: IntoIterator<Item = ModelInputMessage>>(&mut self, values: T) {
        for value in values {
            self.push(value);
        }
    }
}
impl Serialize for SelectedModelInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        let mut seq = serializer.serialize_seq(Some(self.len()))?;
        for value in self.try_shared_iter() {
            seq.serialize_element(value.map_err(serde::ser::Error::custom)?.as_ref())?;
        }
        seq.end()
    }
}
impl<'de> Deserialize<'de> for SelectedModelInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Vec::<ModelInputMessage>::deserialize(deserializer)?.into())
    }
}
impl SelectedInputManifest {
    /// Check a frozen prefix using shared owners and exact canonical references.
    /// Staged canonical messages may acquire a different owner on Ledger append.
    #[must_use]
    pub fn shares_frozen_prefix(&self, root: Option<&Arc<InputNode>>) -> bool {
        let count = root.map_or(0, |node| node.count);
        count <= self.len() && prefix_equal(self.root.as_ref(), root, count, PrefixEvidence::Frozen)
    }

    /// Shares the actual selected values with their exact frozen provenance.
    #[must_use]
    pub fn messages(&self) -> SelectedModelInput {
        SelectedModelInput(self.clone(), Arc::default(), BorrowedBodies::default())
    }
    /// Keep active execution caches out of frozen manifest/snapshot owners.
    #[must_use]
    pub fn messages_with_preparation(&self, previous: &SelectedModelInput) -> SelectedModelInput {
        SelectedModelInput(self.clone(), previous.1.clone(), BorrowedBodies::default())
    }
}
impl IndexMut<usize> for SelectedModelInput {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        assert!(index < self.len(), "model input index");
        self.0.semantic = None;
        self.0.origin = None;
        self.0.edits.clear();
        self.2 = BorrowedBodies::default();
        actual_mut(self.0.root.as_mut().unwrap(), index)
    }
}
fn actual_mut(node: &mut Arc<InputNode>, index: usize) -> &mut ModelInputMessage {
    let node = Arc::make_mut(node);
    node.metrics.take();
    node.digest.take();
    node.budget.take();
    if matches!(node.kind, InputNodeKind::Leaf(_)) {
        if node.stored.is_some() {
            node.restore_mut();
        }
        node.kind = InputNodeKind::Leaf(None);
        node.frozen_count = 0;
        return Arc::make_mut(node.actual.as_mut().expect("actual input"));
    }
    match &mut node.kind {
        InputNodeKind::Leaf(_) => unreachable!(),
        InputNodeKind::Branch { left, right } => {
            node.frozen_count = 0;
            if index < left.count {
                actual_mut(left, index)
            } else {
                actual_mut(right, index - left.count)
            }
        }
    }
}
impl Index<usize> for SelectedModelInput {
    type Output = ModelInputMessage;
    fn index(&self, index: usize) -> &Self::Output {
        assert!(index < self.len(), "native selected model index");
        self.get(index).expect("native selected model index")
    }
}

/// Borrowed ordered model values from the same native selected root.
#[derive(Clone)]
pub struct ModelManifestIter<'a> {
    pending: Vec<&'a InputNode>,
    back_pending: Vec<&'a InputNode>,
    remaining: usize,
    reverse: bool,
    borrowed: &'a BorrowedBodies,
    len: usize,
    front: usize,
}
impl<'a> Iterator for ModelManifestIter<'a> {
    type Item = &'a ModelInputMessage;
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let node = next_model_leaf(&mut self.pending, self.reverse)?;
        let index = if self.reverse {
            self.len - 1 - self.front
        } else {
            self.front
        };
        self.front += 1;
        self.remaining -= 1;
        Some(self.borrowed.get(node, index, self.len))
    }
    fn nth(&mut self, mut n: usize) -> Option<Self::Item> {
        if n >= self.remaining {
            self.remaining = 0;
            return None;
        }
        self.remaining -= n;
        self.front += n;
        while n != 0 {
            let node = self.pending.pop().expect("remaining model input");
            if node.count <= n {
                n -= node.count;
            } else if let InputNodeKind::Branch { left, right } = &node.kind {
                if self.reverse {
                    self.pending.extend([left.as_ref(), right.as_ref()]);
                } else {
                    self.pending.extend([right.as_ref(), left.as_ref()]);
                }
            }
        }
        self.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
fn next_model_leaf<'a>(pending: &mut Vec<&'a InputNode>, reverse: bool) -> Option<&'a InputNode> {
    loop {
        let node = pending.pop()?;
        match &node.kind {
            InputNodeKind::Leaf(_) => {
                #[cfg(any(test, feature = "issue-387-profile", feature = "test-fixtures"))]
                record_actual_visit();
                return Some(node);
            }
            InputNodeKind::Branch { left, right } => {
                if reverse {
                    pending.push(left);
                    pending.push(right);
                } else {
                    pending.push(right);
                    pending.push(left);
                }
            }
        }
    }
}
impl DoubleEndedIterator for ModelManifestIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let node = next_model_leaf(&mut self.back_pending, !self.reverse)?;
        self.remaining -= 1;
        let rank = self.front + self.remaining;
        let index = if self.reverse {
            self.len - 1 - rank
        } else {
            rank
        };
        Some(self.borrowed.get(node, index, self.len))
    }
}
/// Explicit mutable traversal revokes all affected native evidence before exposing values.
pub struct ModelManifestIterMut<'a> {
    pending: Vec<&'a mut InputNode>,
    remaining: usize,
}
impl<'a> Iterator for ModelManifestIterMut<'a> {
    type Item = &'a mut ModelInputMessage;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let node = self.pending.pop()?;
            node.metrics.take();
            node.digest.take();
            node.budget.take();
            node.frozen_count = 0;
            if node.stored.is_some() {
                node.restore_mut();
            }
            match &mut node.kind {
                InputNodeKind::Leaf(evidence) => {
                    *evidence = None;
                    self.remaining -= 1;
                    return Some(Arc::make_mut(
                        node.actual.as_mut().expect("actual model input"),
                    ));
                }
                InputNodeKind::Branch { left, right } => {
                    self.pending.push(Arc::make_mut(right));
                    self.pending.push(Arc::make_mut(left));
                }
            }
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for ModelManifestIterMut<'_> {}
impl<'a> IntoIterator for &'a mut SelectedModelInput {
    type Item = &'a mut ModelInputMessage;
    type IntoIter = ModelManifestIterMut<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
pub struct OwnedModelManifestIter {
    pending: Vec<Arc<InputNode>>,
    remaining: usize,
}
impl Iterator for OwnedModelManifestIter {
    type Item = ModelInputMessage;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let node = self.pending.pop()?;
            match &node.kind {
                InputNodeKind::Leaf(_) => {
                    self.remaining -= 1;
                    let value = node.lease().expect("read selected history body");
                    #[cfg(any(test, feature = "test-fixtures"))]
                    record_value(&value, true);
                    return Some(Arc::unwrap_or_clone(value));
                }
                InputNodeKind::Branch { left, right } => {
                    self.pending.push(right.clone());
                    self.pending.push(left.clone());
                }
            }
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for OwnedModelManifestIter {}
impl IntoIterator for SelectedModelInput {
    type Item = ModelInputMessage;
    type IntoIter = OwnedModelManifestIter;
    fn into_iter(self) -> Self::IntoIter {
        OwnedModelManifestIter {
            remaining: self.len(),
            pending: self.0.root.into_iter().collect(),
        }
    }
}
impl ExactSizeIterator for ModelManifestIter<'_> {}
impl<'a> IntoIterator for &'a SelectedModelInput {
    type Item = &'a ModelInputMessage;
    type IntoIter = ModelManifestIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

struct BudgetCounter(usize);
impl std::io::Write for BudgetCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|n| *n <= 8 * 1024 * 1024)
            .ok_or_else(|| std::io::Error::other("frozen Derived input byte bound"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn derived_budget(value: &super::projected::DerivedModelMessage) -> Result<usize, ()> {
    let mut bytes = BudgetCounter(0);
    serde_json::to_writer(&mut bytes, value).map_err(|_| ())?;
    Ok(bytes.0)
}
fn admit_change(
    selected: &SelectedInputManifest,
    message: &ModelInputMessage,
    replaced: Option<usize>,
) -> bool {
    let added = match message {
        ModelInputMessage::Derived(value) => match derived_budget(value) {
            Ok(n) => n,
            Err(()) => return false,
        },
        _ => 0,
    };
    let prior = match selected.root.as_ref().map(|n| node_budget(n)).transpose() {
        Ok(n) => n.unwrap_or(0),
        Err(()) => return false,
    };
    let removed = match replaced.and_then(|i| selected.get(i)) {
        Some(FrozenModelInput::Derived(value)) => match derived_budget(value) {
            Ok(n) => n,
            Err(()) => return false,
        },
        _ => 0,
    };
    prior
        .checked_sub(removed)
        .and_then(|n| n.checked_add(added))
        .is_some_and(|n| n <= 8 * 1024 * 1024)
}
fn node_budget(node: &InputNode) -> Result<usize, ()> {
    *node.budget.get_or_init(|| match &node.kind {
        InputNodeKind::Leaf(value) => match value.as_deref().ok_or(())? {
            FrozenModelInput::Derived(value) => derived_budget(value),
            FrozenModelInput::Original(_) | FrozenModelInput::RequestOnly(_) => Ok(0),
        },
        InputNodeKind::Branch { left, right } => {
            let a = node_budget(left)?;
            let b = node_budget(right)?;
            a.checked_add(b)
                .filter(|bytes| *bytes <= 8 * 1024 * 1024)
                .ok_or(())
        }
    })
}
impl SelectedInputManifest {
    pub fn validate_budget(&self) -> Result<(), String> {
        if self.invalid_budget {
            return Err("frozen input exceeds Derived byte budget".into());
        }
        if let Some(root) = &self.root {
            node_budget(root)
                .map_err(|()| "frozen input exceeds Derived byte budget".to_owned())?;
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
pub fn node_at(node: &Arc<InputNode>, index: usize) -> &Arc<InputNode> {
    match &node.kind {
        InputNodeKind::Leaf(_) => node,
        InputNodeKind::Branch { left, right } => {
            if index < left.count {
                node_at(left, index)
            } else {
                node_at(right, index - left.count)
            }
        }
    }
}
impl SelectedInputManifest {
    pub fn certify_selection(
        &mut self,
        owner: u64,
        epoch: u64,
        cut: crate::context::resources::RequestHistoryCut,
    ) {
        self.origin = Some(Arc::new(SelectionOrigin {
            owner,
            epoch,
            cut,
            baseline: self.root.clone(),
        }));
        self.edits.clear();
    }
}

/// Carry the native selection through the exact append and insertion that
/// construct this request. The historical prefix is not scanned for equality.
pub fn assemble_selected_model_input(
    scope: &rustx_identity::ConversationId,
    historical: &crate::model::selected_input::SelectedModelInput,
    manifest: &crate::model::selected_input::SelectedInputManifest,
    staged: &[MessageBlock],
    carryover: Option<&crate::model::input::RenderedUnresolvedOutputCarryover>,
    anchor: Option<&crate::model::input::RequestOnlyInsertionAnchor>,
) -> Result<
    (
        crate::model::selected_input::SelectedModelInput,
        crate::model::selected_input::SelectedInputManifest,
    ),
    String,
> {
    #[cfg(test)]
    let _reads = PreparationReads::new();
    #[cfg(test)]
    let _profile = crate::agent::execution::attribution::Timer::new(
        crate::agent::execution::attribution::Phase::InputAssembly,
    );
    if !manifest
        .messages_with_preparation(historical)
        .same_input(historical)
    {
        return Err("historical input differs from its native manifest".into());
    }
    let mut selected = manifest.clone();
    for message in staged {
        selected = selected.append(
            scope,
            &crate::model::input::ModelInputMessage::Canonical(message.clone()),
        );
    }
    if let Some(carryover) = carryover {
        let anchor = anchor
            .ok_or_else(|| "request-only carryover has no frozen insertion anchor".to_owned())?;
        let position = match anchor {
            crate::model::input::RequestOnlyInsertionAnchor::AfterCanonical => historical.len(),
            crate::model::input::RequestOnlyInsertionAnchor::BeforeMessage(id) => {
                selected.messages().canonical_position(id).ok_or_else(|| {
                    format!("request-only carryover anchor message {id} is absent from the request")
                })?
            }
        };
        selected = selected.insert(
            scope,
            position,
            &crate::model::input::ModelInputMessage::RequestOnly(
                crate::model::input::RequestOnlyModelContext::UnresolvedOutputCarryover(
                    carryover.clone(),
                ),
            ),
        );
    }
    Ok((selected.messages_with_preparation(historical), selected))
}

#[cfg(test)]
mod selected_input_tests {
    use super::*;
    use crate::message::{
        content::TextBlock,
        types::{InboundKind, UserContentBlock, UserMessageBlock, UserSource},
    };
    use crate::model::input::{
        CarryoverOmissionCounts, RenderedUnresolvedOutputCarryover, RequestOnlyInsertionAnchor,
        RequestOnlyModelContext, UnresolvedOutputSettlement, assemble_model_input, canonical_input,
    };
    use crate::model::projected::FrozenModelInput;
    use rustx_identity::ConversationId;
    use rustx_identity::{MessageId, PublicationStreamId};

    fn original(id: &str) -> MessageBlock {
        MessageBlock::User(UserMessageBlock {
            id: MessageId::new(id),
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
            content: vec![UserContentBlock::Text(TextBlock {
                text: format!("body {id}"),
            })],
        })
    }

    #[test]
    fn spilled_ranges_preserve_wire_bytes_metrics_and_copy_on_write() {
        let scope = ConversationId::generate();
        let expected: Vec<ModelInputMessage> = (0..5)
            .map(|n| original(&format!("id-{n}")).into())
            .collect();
        let mut manifest = SelectedInputManifest::from_messages(&scope, std::iter::empty());
        // Force the same transition as a full resident prefix using tiny bodies.
        manifest.history.resident_bytes = crate::context::resources::COMPACTION_RESOURCE_BYTES_MAX;
        for value in &expected {
            manifest
                .append_history(&scope, Arc::new(value.clone()))
                .unwrap();
        }
        let input = manifest.messages();
        let hot: SelectedModelInput = expected.clone().into();
        assert_eq!(input.semantic_fingerprint(), hot.semantic_fingerprint());
        assert_eq!(input.visible_bytes(1..4), hot.visible_bytes(1..4));
        assert_eq!(
            serde_json::to_vec(&input).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        assert!(input.same_input(&hot));
        assert_eq!(input.canonical_position(original("id-3").id()), Some(3));
        let range = input.range(1..4);
        let mut iter = range.iter_rev();
        assert_eq!(iter.next_back(), Some(&expected[1]));
        assert_eq!(iter.next(), Some(&expected[3]));
        assert_eq!(iter.next(), Some(&expected[2]));
        assert!(iter.next().is_none());
        assert_eq!(range.to_vec(), expected[1..4]);
        let mut edited = input.clone();
        assert_eq!(edited.iter().nth(2), Some(&expected[2]));
        edited[2] = original("replacement").into();
        edited.insert(1, original("inserted").into());
        assert_eq!(edited[3].canonical_id(), Some(original("replacement").id()));
        assert_eq!(edited[2], expected[1]);
        assert_eq!(input.try_shared(2).unwrap().as_ref(), &expected[2]);
        assert_eq!(input.to_vec(), expected);
    }

    #[test]
    fn selected_assembly_carries_exact_inherited_prefix_staged_append_and_actual_request_only_insertion()
     {
        let ancestor = ConversationId::generate();
        let local = ConversationId::generate();
        let historical = canonical_input(&[original("old-a"), original("old-b")]);
        let root = crate::model::selected_input::SelectedInputManifest::from_messages(
            &ancestor,
            &historical,
        );
        let unchanged = serde_json::to_vec(&root).unwrap();
        let staged = [original("new-a"), original("new-b")];
        let carryover = RenderedUnresolvedOutputCarryover {
            source_stream_id: PublicationStreamId::new("original-publication"),
            source_settlement: UnresolvedOutputSettlement::Unaccepted,
            records: Vec::new(),
            omitted_blocks: CarryoverOmissionCounts::default(),
        };
        for anchor in [
            RequestOnlyInsertionAnchor::BeforeMessage(MessageId::new("old-b")),
            RequestOnlyInsertionAnchor::AfterCanonical,
        ] {
            let (messages, selected) = assemble_selected_model_input(
                &local,
                &root.messages(),
                &root,
                &staged,
                Some(&carryover),
                Some(&anchor),
            )
            .unwrap();
            assert_eq!(
                messages.to_vec(),
                assemble_model_input(&historical, &staged, Some(&carryover), Some(&anchor))
                    .unwrap()
            );
            let position = if matches!(anchor, RequestOnlyInsertionAnchor::BeforeMessage(_)) {
                1
            } else {
                2
            };
            let mut expected: Vec<_> = root.iter().cloned().collect();
            expected.extend(
                crate::model::selected_input::SelectedInputManifest::from_messages(
                    &local,
                    &canonical_input(&staged),
                )
                .iter()
                .cloned(),
            );
            expected.insert(
                position,
                FrozenModelInput::RequestOnly(RequestOnlyModelContext::UnresolvedOutputCarryover(
                    carryover.clone(),
                )),
            );
            assert_eq!(selected.iter().cloned().collect::<Vec<_>>(), expected);
            assert_eq!(serde_json::to_vec(&root).unwrap(), unchanged);
            assert_eq!(selected.len(), 5);
            assert!(
                matches!(selected.get(0), Some(FrozenModelInput::Original(source)) if source.conversation_id == ancestor)
            );
            assert!(
                matches!(selected.get(4), Some(FrozenModelInput::Original(source)) if source.conversation_id == local)
            );
        }
        let (same, selected) =
            assemble_selected_model_input(&local, &root.messages(), &root, &[], None, None)
                .unwrap();
        assert_eq!(same.to_vec(), historical);
        assert_eq!(serde_json::to_vec(&selected).unwrap(), unchanged);
    }

    #[test]
    fn assembly_rejects_an_absent_carryover_anchor() {
        let local = ConversationId::generate();
        let ancestor = ConversationId::generate();
        let historical = canonical_input(&[original("old-a"), original("old-b")]);
        let root = crate::model::selected_input::SelectedInputManifest::from_messages(
            &ancestor,
            &historical,
        );
        let carryover = RenderedUnresolvedOutputCarryover {
            source_stream_id: PublicationStreamId::new("original-publication"),
            source_settlement: UnresolvedOutputSettlement::Unaccepted,
            records: Vec::new(),
            omitted_blocks: CarryoverOmissionCounts::default(),
        };
        assert!(
            assemble_selected_model_input(
                &local,
                &root.messages(),
                &root,
                &[],
                Some(&carryover),
                Some(&RequestOnlyInsertionAnchor::BeforeMessage(MessageId::new(
                    "absent"
                )))
            )
            .is_err()
        );
    }
}
