//! App notifications waiting for room in the stack of toasts.

use std::collections::VecDeque;
use std::time::Duration;

const LIMIT: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Notice {
    pub id: u32,
    pub title: String,
    pub body: String,
    pub urgent: bool,
    pub lifetime: Duration,
}

/// Urgent notices first, otherwise oldest first.
#[derive(Default)]
pub(super) struct Queue(VecDeque<Notice>);

impl Queue {
    /// Adds a notice, or updates the waiting one with its ID. Returns one dropped to make room.
    pub(super) fn add(&mut self, notice: Notice) -> Option<u32> {
        self.remove(notice.id);
        let dropped = (self.0.len() == LIMIT).then(|| self.0.pop_back()).flatten();
        let at = if notice.urgent {
            self.0.iter().take_while(|waiting| waiting.urgent).count()
        } else {
            self.0.len()
        };
        self.0.insert(at, notice);
        dropped.map(|notice| notice.id)
    }

    pub(super) fn next(&mut self) -> Option<Notice> {
        self.0.pop_front()
    }

    pub(super) fn remove(&mut self, id: u32) -> bool {
        let before = self.0.len();
        self.0.retain(|waiting| waiting.id != id);
        self.0.len() < before
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(id: u32, urgent: bool) -> Notice {
        Notice {
            id,
            title: String::new(),
            body: String::new(),
            urgent,
            lifetime: Duration::from_secs(6),
        }
    }

    #[test]
    fn urgent_notices_go_first_and_updates_do_not_repeat() {
        let mut queue = Queue::default();
        for (id, urgent) in [(1, false), (2, false), (3, true), (4, true), (1, false)] {
            assert_eq!(queue.add(notice(id, urgent)), None);
        }
        let order: Vec<_> = std::iter::from_fn(|| queue.next())
            .map(|notice| notice.id)
            .collect();
        assert_eq!(order, [3, 4, 2, 1]);
    }

    #[test]
    fn a_noisy_app_cannot_grow_the_queue() {
        let mut queue = Queue::default();
        for id in 0..100 {
            queue.add(notice(id, false));
        }
        assert_eq!(queue.0.len(), LIMIT);
        assert!(queue.remove(0));
        assert!(!queue.remove(0));
    }
}
