// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Which fingers are down, and the input events that change them (`Touchscreen` of `../touch.cpp`).

use wsa_guest::input::{
    InputEvent, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, BTN_TOUCH, EV_ABS,
    EV_KEY, EV_SYN, SYN_REPORT,
};
use wsa_proto::touch::{Contact, SLOTS};

/// A finger that is down.
#[derive(Clone, Copy)]
struct Finger {
    tracking_id: i32,
    x: u16,
    y: u16,
}

#[derive(Default)]
pub struct Fingers {
    slots: [Option<Finger>; SLOTS as usize],
    next_tracking_id: i32,
}

impl Fingers {
    fn touching(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    /// One input frame: every contact, then a single `SYN_REPORT`. Empty when nothing changes.
    /// Contacts of slots there are not are skipped.
    pub fn apply(&mut self, contacts: &[Contact]) -> Vec<InputEvent> {
        let mut events = Vec::with_capacity(contacts.len() * 5 + 4);
        let was_touching = self.touching();
        for c in contacts {
            let Some(slot) = self.slots.get_mut(usize::from(c.slot)) else {
                continue;
            };
            let select = InputEvent::new(EV_ABS, ABS_MT_SLOT, i32::from(c.slot));
            if c.is_down() {
                events.push(select);
                let tracking_id = match slot {
                    Some(finger) => finger.tracking_id,
                    None => {
                        let id = self.next_tracking_id;
                        self.next_tracking_id = (id + 1) & 0xFFFF;
                        events.push(InputEvent::new(EV_ABS, ABS_MT_TRACKING_ID, id));
                        id
                    }
                };
                events.push(InputEvent::new(EV_ABS, ABS_MT_POSITION_X, i32::from(c.x)));
                events.push(InputEvent::new(EV_ABS, ABS_MT_POSITION_Y, i32::from(c.y)));
                *slot = Some(Finger {
                    tracking_id,
                    x: c.x,
                    y: c.y,
                });
            } else if slot.take().is_some() {
                events.push(select);
                events.push(InputEvent::new(EV_ABS, ABS_MT_TRACKING_ID, -1));
            }
        }
        if events.is_empty() {
            return events;
        }
        let touching = self.touching();
        if touching != was_touching {
            events.push(InputEvent::new(EV_KEY, BTN_TOUCH, i32::from(touching)));
        }
        // Single-touch axes for readers that look only at them: the first finger that is down.
        if let Some(first) = self.slots.iter().flatten().next() {
            events.push(InputEvent::new(EV_ABS, ABS_X, i32::from(first.x)));
            events.push(InputEvent::new(EV_ABS, ABS_Y, i32::from(first.y)));
        }
        events.push(InputEvent::new(EV_SYN, SYN_REPORT, 0));
        events
    }

    /// Lifts every finger that is down (a host that went away, or `Release`).
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        let up: Vec<Contact> = (0..SLOTS)
            .filter(|&slot| self.slots[usize::from(slot)].is_some())
            .map(|slot| Contact {
                slot,
                ..Contact::default()
            })
            .collect();
        self.apply(&up)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_proto::touch::DOWN;

    fn at(slot: u8, x: u16, y: u16) -> Contact {
        Contact {
            slot,
            flags: DOWN,
            x,
            y,
            reserved: 0,
        }
    }
    fn up(slot: u8) -> Contact {
        Contact {
            slot,
            ..Contact::default()
        }
    }
    fn abs(code: u16, value: i32) -> InputEvent {
        InputEvent::new(EV_ABS, code, value)
    }
    const SYN: InputEvent = InputEvent::new(EV_SYN, SYN_REPORT, 0);

    #[test]
    fn fingers_go_down_move_and_up() {
        let mut f = Fingers::default();
        assert_eq!(
            f.apply(&[at(3, 10, 20), at(1, 30, 65535)]),
            [
                abs(ABS_MT_SLOT, 3),
                abs(ABS_MT_TRACKING_ID, 0),
                abs(ABS_MT_POSITION_X, 10),
                abs(ABS_MT_POSITION_Y, 20),
                abs(ABS_MT_SLOT, 1),
                abs(ABS_MT_TRACKING_ID, 1),
                abs(ABS_MT_POSITION_X, 30),
                abs(ABS_MT_POSITION_Y, 65535),
                InputEvent::new(EV_KEY, BTN_TOUCH, 1),
                abs(ABS_X, 30), // slot 1 comes first
                abs(ABS_Y, 65535),
                SYN,
            ]
        );
        // A move keeps the tracking id; a finger that is not down does not go up.
        assert_eq!(
            f.apply(&[at(3, 11, 21), up(1), up(5)]),
            [
                abs(ABS_MT_SLOT, 3),
                abs(ABS_MT_POSITION_X, 11),
                abs(ABS_MT_POSITION_Y, 21),
                abs(ABS_MT_SLOT, 1),
                abs(ABS_MT_TRACKING_ID, -1),
                abs(ABS_X, 11),
                abs(ABS_Y, 21),
                SYN,
            ]
        );
        let last = [
            abs(ABS_MT_SLOT, 3),
            abs(ABS_MT_TRACKING_ID, -1),
            InputEvent::new(EV_KEY, BTN_TOUCH, 0),
            SYN,
        ];
        assert_eq!(f.release_all(), last);
        assert!(f.release_all().is_empty());
    }

    #[test]
    fn nothing_to_do_writes_nothing() {
        let mut f = Fingers::default();
        assert!(f.apply(&[]).is_empty());
        assert!(f.apply(&[up(0), at(10, 1, 1), at(255, 1, 1)]).is_empty());
    }

    #[test]
    fn tracking_ids_wrap() {
        let mut f = Fingers {
            next_tracking_id: 0xFFFF,
            ..Fingers::default()
        };
        assert_eq!(f.apply(&[at(0, 0, 0)])[1], abs(ABS_MT_TRACKING_ID, 0xFFFF));
        assert_eq!(f.apply(&[at(1, 0, 0)])[1], abs(ABS_MT_TRACKING_ID, 0));
    }
}
