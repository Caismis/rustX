use super::{CollectionFrontier, ContentBinding, ProjectionMetadata};
use crate::observation::bounded::CHECKPOINT_TARGET_BYTES;
use crate::observation::metadata::{MetadataFragment, Size};
use serde::Serialize;
use std::sync::{Arc, Mutex, OnceLock};
fn array_size<T: Serialize + schemars::JsonSchema>(values: &[MetadataFragment<T>]) -> Size {
    let mut size = Size {
        budget: values.len().checked_mul(2).and_then(|n| n.checked_add(2)),
        exact: values.len().saturating_sub(1).checked_add(2),
    };
    for value in values {
        let item = value.size();
        size.budget = size
            .budget
            .zip(item.budget)
            .and_then(|(a, b)| a.checked_add(b));
        size.exact = size
            .exact
            .zip(item.exact)
            .and_then(|(a, b)| a.checked_add(b));
    }
    size.budget = size
        .budget
        .filter(|budget| *budget <= CHECKPOINT_TARGET_BYTES);
    size
}

type Fragments<T> = Arc<Vec<MetadataFragment<T>>>;

struct PreparedArray<T> {
    original: Fragments<T>,
    sorted: OnceLock<Fragments<T>>,
    size: Size,
}

impl<T> PreparedArray<T> {
    fn sorted(&self, compare: impl Fn(&T, &T) -> std::cmp::Ordering) -> Fragments<T> {
        self.sorted
            .get_or_init(|| {
                #[cfg(test)]
                ARRAY_WORK.with(|work| {
                    let mut counts = work.get();
                    counts[1] += 1;
                    work.set(counts);
                });
                if self.original.is_sorted_by(|a, b| !compare(a, b).is_gt()) {
                    return self.original.clone();
                }
                let mut sorted = self.original.as_ref().clone();
                sorted.sort_by(|a, b| compare(a, b));
                Arc::new(sorted)
            })
            .clone()
    }
}

struct ArrayCache<T>(Option<Arc<PreparedArray<T>>>);
impl<T> Default for ArrayCache<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T: Serialize + schemars::JsonSchema> ArrayCache<T> {
    fn prepare(&mut self, mut values: Vec<MetadataFragment<T>>) -> Arc<PreparedArray<T>> {
        if let Some(previous) = &self.0
            && previous.original.len() == values.len()
            && previous
                .original
                .iter()
                .zip(&values)
                .all(|(a, b)| a.same_owner(b))
        {
            #[cfg(test)]
            ARRAY_WORK.with(|work| {
                let mut counts = work.get();
                counts[2] += 1;
                work.set(counts);
            });
            return Arc::clone(previous);
        }
        #[cfg(test)]
        ARRAY_WORK.with(|work| {
            let mut counts = work.get();
            counts[0] += 1;
            work.set(counts);
        });
        let size = array_size(&values);
        values.shrink_to_fit();
        let prepared = Arc::new(PreparedArray {
            original: Arc::new(values),
            sorted: OnceLock::new(),
            size,
        });
        self.0 = Some(Arc::clone(&prepared));
        prepared
    }
}

#[derive(Clone, Default)]
pub(crate) struct MetadataArrays(Arc<Mutex<LatestMetadata>>);
#[derive(Default)]
struct LatestMetadata {
    content: ArrayCache<ContentBinding>,
    collections: ArrayCache<CollectionFrontier>,
}
pub(crate) struct PreparedMetadata {
    content: Arc<PreparedArray<ContentBinding>>,
    collections: Arc<PreparedArray<CollectionFrontier>>,
    read_cut: Size,
}
impl MetadataArrays {
    pub(crate) fn prepare_capture(
        &self,
        read_cut: &crate::observation::cut::ViewSources,
        content: Vec<MetadataFragment<ContentBinding>>,
        collections: Vec<MetadataFragment<CollectionFrontier>>,
    ) -> PreparedMetadata {
        let mut latest = self.0.lock().expect("immutable metadata cache");
        PreparedMetadata {
            content: latest.content.prepare(content),
            collections: latest.collections.prepare(collections),
            read_cut: read_cut.size(),
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare(&self, metadata: &ProjectionMetadata) -> PreparedMetadata {
        self.prepare_capture(
            &metadata.read_cut,
            metadata.content.as_ref().clone(),
            metadata.collections.as_ref().clone(),
        )
    }
}
impl PreparedMetadata {
    pub(crate) fn metadata(
        &self,
        read_cut: crate::observation::cut::ViewSources,
    ) -> ProjectionMetadata {
        ProjectionMetadata {
            read_cut,
            content: self.content.sorted(|a, b| a.path.cmp(&b.path)),
            collections: self.collections.sorted(|a, b| a.domain.cmp(&b.domain)),
        }
    }

    #[cfg(test)]
    pub(crate) fn sort_into(&self, metadata: &mut ProjectionMetadata) {
        metadata.content = self.content.sorted(|a, b| a.path.cmp(&b.path));
        metadata.collections = self.collections.sorted(|a, b| a.domain.cmp(&b.domain));
    }
    pub(crate) fn fragment_budget(&self) -> Option<usize> {
        ProjectionMetadata::budget_with_arrays(
            self.read_cut.budget,
            self.collections.size.budget,
            self.content.size.budget,
        )
    }
}

impl ProjectionMetadata {
    #[cfg(test)]
    pub(crate) fn fragment_budget(&self) -> Option<usize> {
        Self::budget_with_arrays(
            self.read_cut.size().budget,
            array_size(&self.collections).budget,
            array_size(&self.content).budget,
        )
    }
    fn budget_with_arrays(
        read_cut: Option<usize>,
        collections: Option<usize>,
        content: Option<usize>,
    ) -> Option<usize> {
        2_usize
            .checked_add("read_cut".len() + 5)?
            .checked_add(read_cut?)?
            .checked_add("collections".len() + 5)?
            .checked_add(collections?)?
            .checked_add("content".len() + 5)?
            .checked_add(content?)
    }
}

#[cfg(test)]
thread_local! { static ARRAY_WORK: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) }; }
#[cfg(test)]
pub(crate) fn take_array_work() -> [usize; 3] {
    ARRAY_WORK.with(|work| work.replace([0; 3]))
}
