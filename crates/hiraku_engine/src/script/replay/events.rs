use super::ReplayEvent;
use serde::{Deserialize, Serialize};
use std::{ops::Index, sync::Arc};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ReplayEvents(Arc<Vec<Arc<ReplayEvent>>>, #[serde(skip)] usize);

impl<'de> Deserialize<'de> for ReplayEvents {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<Arc<ReplayEvent>>::deserialize(deserializer).map(Self::from_shared)
    }
}

impl ReplayEvents {
    pub(crate) fn from_shared(events: Vec<Arc<ReplayEvent>>) -> Self {
        let random_count = events.iter().filter(|event| is_random(event)).count();
        Self(Arc::new(events), random_count)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&ReplayEvent> {
        self.0.get(index).map(Arc::as_ref)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &ReplayEvent> + ExactSizeIterator {
        self.0.iter().map(Arc::as_ref)
    }

    pub(crate) fn iter_shared(&self) -> impl Iterator<Item = &Arc<ReplayEvent>> {
        self.0.iter()
    }

    pub(crate) fn random_count(&self) -> usize {
        self.1
    }

    pub(crate) fn prefix(&self, end: usize) -> Self {
        debug_assert!(end <= self.0.len());
        if end == self.0.len() {
            return self.clone();
        }
        Self::from_shared(self.0[..end].to_vec())
    }

    pub fn push(&mut self, event: ReplayEvent) {
        let random = usize::from(is_random(&event));
        Arc::make_mut(&mut self.0).push(Arc::new(event));
        self.1 += random; // Bounded by the vector's length.
    }
}

fn is_random(event: &ReplayEvent) -> bool {
    matches!(event, ReplayEvent::Input { kind: super::InputKind::Random, .. })
}

impl Index<usize> for ReplayEvents {
    type Output = ReplayEvent;

    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_share_events_and_prefix_recomputes_random_count() {
        let mut events = ReplayEvents::default();
        events.push(ReplayEvent::Dialogue {
            count: 1,
            digest: "alice".into(),
        });
        let snapshot = events.clone();
        assert!(Arc::ptr_eq(&events.0, &snapshot.0));
        events.push(ReplayEvent::Input {
            kind: crate::script::replay::InputKind::Random,
            point: crate::script::replay::ReplayPoint {
                script: "memory://scene.hks".into(),
                signature: "random:0,10".into(),
            },
            value: crate::state::StoredValue::Int(4),
        });
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot.random_count(), 0);
        assert_eq!(events.random_count(), 1);
        assert!(Arc::ptr_eq(&events.0[0], &snapshot.0[0]));

        let full_prefix = events.prefix(events.len());
        assert!(Arc::ptr_eq(&events.0, &full_prefix.0));
        assert_eq!(full_prefix.random_count(), 1);

        let trimmed = events.prefix(1);
        assert_eq!(trimmed.len(), 1);
        assert_eq!(trimmed.random_count(), 0);
        assert!(Arc::ptr_eq(&events.0[0], &trimmed.0[0]));
    }

    #[test]
    fn shared_events_keep_the_plain_sequence_wire_format() {
        let mut events = ReplayEvents::default();
        events.push(ReplayEvent::Dialogue {
            count: 2,
            digest: "alice".into(),
        });
        let bytes = hiraku_script::hson::to_vec(&events).expect("encode shared events");
        let plain: Vec<ReplayEvent> =
            hiraku_script::hson::from_slice(&bytes).expect("ordinary sequence");
        assert_eq!(plain.as_slice(), &[events[0].clone()]);
        let restored: ReplayEvents =
            hiraku_script::hson::from_slice(&bytes).expect("shared sequence");
        assert_eq!(restored, events);
    }
}
