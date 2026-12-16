use std::sync::Weak;

use crate::runtime::conversation_runtime::ConversationRuntime;

use super::session::{SessionCatalog, SessionId};

pub(crate) fn arm_display_projection(
    catalog: Weak<tokio::sync::Mutex<SessionCatalog>>,
    session_id: SessionId,
    runtime: &ConversationRuntime,
) {
    let mut observations = match runtime.session_observation_metadata() {
        Ok(observations) => observations,
        Err(error) => {
            tracing::warn!(
                %session_id,
                %error,
                "display projection publisher could not subscribe; the projection stays absent"
            );
            return;
        }
    };
    #[cfg(test)]
    let probe = install_probe(&session_id);
    tokio::spawn(async move {
        // One-shot: this loop returns after handling the first qualifying
        // commit (rendered or not, published or not) and when the slot
        // closes. It never outlives its purpose.
        loop {
            let metadata = observations.borrow_and_update().clone();
            let crate::runtime::observation::OpeningUserPreview::Observed { preview } =
                metadata.opening_preview
            else {
                if metadata.closed || observations.changed().await.is_err() {
                    #[cfg(test)]
                    finish(&probe, false, false);
                    return;
                }
                continue;
            };
            let Some(preview) = preview else {
                #[cfg(test)]
                finish(&probe, false, false);
                return;
            };
            #[cfg(test)]
            publication_test_support::park(&session_id).await;
            let Some(catalog) = catalog.upgrade() else {
                #[cfg(test)]
                finish(&probe, true, false);
                return;
            };
            match catalog
                .lock()
                .await
                .publish_display_preview(&session_id, &preview)
            {
                Ok(published) => {
                    let _ = published;
                    #[cfg(test)]
                    finish(&probe, true, published);
                }
                Err(error) => {
                    tracing::warn!(
                        %session_id,
                        %error,
                        "display projection publication failed; canonical history is unaffected"
                    );
                    #[cfg(test)]
                    finish(&probe, true, false);
                }
            }
            return;
        }
    });
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DisplayProjectionProbe {
    pub(crate) finished: bool,
    pub(crate) attempted: bool,
    pub(crate) published: bool,
}

/// The latest probe of each armed Session, replaced on every re-arm.
#[cfg(test)]
fn probes() -> &'static std::sync::Mutex<
    std::collections::BTreeMap<SessionId, tokio::sync::watch::Sender<DisplayProjectionProbe>>,
> {
    static PROBES: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::BTreeMap<
                SessionId,
                tokio::sync::watch::Sender<DisplayProjectionProbe>,
            >,
        >,
    > = std::sync::OnceLock::new();
    PROBES.get_or_init(Default::default)
}

#[cfg(test)]
fn install_probe(session_id: &SessionId) -> tokio::sync::watch::Sender<DisplayProjectionProbe> {
    let (sender, _) = tokio::sync::watch::channel(DisplayProjectionProbe::default());
    probes()
        .lock()
        .expect("display projection probe registry lock poisoned")
        .insert(session_id.clone(), sender.clone());
    sender
}

/// Subscribes to the probe of the publisher armed for `session_id`, when one
/// was armed. Tests await `finished` (with a timeout as a deadlock guard
/// only) instead of sleeping.
#[cfg(test)]
pub(crate) fn display_projection_probe(
    session_id: &SessionId,
) -> Option<tokio::sync::watch::Receiver<DisplayProjectionProbe>> {
    probes()
        .lock()
        .expect("display projection probe registry lock poisoned")
        .get(session_id)
        .map(tokio::sync::watch::Sender::subscribe)
}

#[cfg(test)]
fn finish(
    probe: &tokio::sync::watch::Sender<DisplayProjectionProbe>,
    attempted: bool,
    published: bool,
) {
    probe.send_replace(DisplayProjectionProbe {
        finished: true,
        attempted,
        published,
    });
}

#[cfg(test)]
pub(crate) mod publication_test_support {
    use std::sync::{Arc, Mutex, Weak};

    use tokio::sync::watch;

    use super::SessionId;

    /// One parking place. `arrivals` counts publications parked *right now*,
    /// so a test can require that N racers all observed absence before any of
    /// them is allowed to write.
    #[derive(Debug)]
    pub(crate) struct PublicationGate {
        arrivals: watch::Sender<usize>,
        release: watch::Sender<bool>,
    }

    static GATES: Mutex<Vec<(SessionId, Weak<PublicationGate>)>> = Mutex::new(Vec::new());

    /// Arms the gate for one Session. The returned handle owns the gate:
    /// dropping it disarms the seam for that Session.
    pub(crate) fn arm(session_id: &SessionId) -> Arc<PublicationGate> {
        let gate = Arc::new(PublicationGate {
            arrivals: watch::channel(0).0,
            release: watch::channel(false).0,
        });
        let mut gates = GATES.lock().expect("display publication gate registry");
        gates.retain(|(id, weak)| id != session_id && weak.strong_count() > 0);
        gates.push((session_id.clone(), Arc::downgrade(&gate)));
        gate
    }

    impl PublicationGate {
        pub(crate) async fn parked(&self, count: usize) {
            self.arrivals
                .subscribe()
                .wait_for(|arrivals| *arrivals >= count)
                .await
                .expect("the gate outlives its parked publications");
        }

        pub(crate) fn release(&self) {
            self.release.send_replace(true);
        }
    }

    pub(crate) async fn park(session_id: &SessionId) {
        let gate = GATES
            .lock()
            .expect("display publication gate registry")
            .iter()
            .find_map(|(id, weak)| (id == session_id).then(|| weak.upgrade()).flatten());
        let Some(gate) = gate else { return };
        let mut release = gate.release.subscribe();
        gate.arrivals.send_modify(|arrivals| *arrivals += 1);
        release
            .wait_for(|released| *released)
            .await
            .expect("the gate outlives its parked publications");
        gate.arrivals.send_modify(|arrivals| *arrivals -= 1);
    }
}
