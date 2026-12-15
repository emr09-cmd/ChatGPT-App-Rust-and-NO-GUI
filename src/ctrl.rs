//! Detects "Ctrl pressed N times in a row" from a stream of key events.
//!
//! Plain Rust with no Windows calls, so it can be unit tested on any platform.
//! Times are the millisecond tick counts that Windows puts on each key event.

pub const VK_CONTROL: u32 = 0x11;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;

/// AltGr (used for @ $ { [ on many layouts, including Danish) is reported by
/// Windows as a Ctrl press with this scan code followed by a right Alt press.
/// It is not a real Ctrl press.
const ALTGR_FAKE_CTRL_SCAN: u32 = 0x21D;

fn is_ctrl(vk: u32) -> bool {
    matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL)
}

pub struct CtrlTracker {
    required: u32,
    max_gap_ms: u32,
    count: u32,
    last_press: u32,
    ctrl_down: bool,
}

impl CtrlTracker {
    pub fn new(required: u32, max_gap_ms: u32) -> Self {
        CtrlTracker { required: required.max(2), max_gap_ms, count: 0, last_press: 0, ctrl_down: false }
    }

    /// Feeds one key event. Returns true when the last Ctrl press completed
    /// the sequence.
    ///
    /// Any other key going down (including Shift, Alt and Win) starts the
    /// count over, so Ctrl+C, Ctrl+Click shortcuts and normal typing never
    /// add up to a trigger.
    pub fn key_event(&mut self, vk: u32, scan_code: u32, down: bool, time_ms: u32) -> bool {
        if !is_ctrl(vk) {
            if down {
                self.count = 0;
            }
            return false;
        }

        if scan_code == ALTGR_FAKE_CTRL_SCAN {
            return false;
        }

        if !down {
            self.ctrl_down = false;
            return false;
        }

        // Holding Ctrl makes Windows repeat the key-down event; only the
        // first one is a press.
        if self.ctrl_down {
            return false;
        }
        self.ctrl_down = true;

        if self.count > 0 && time_ms.wrapping_sub(self.last_press) > self.max_gap_ms {
            self.count = 0;
        }
        self.count += 1;
        self.last_press = time_ms;

        if self.count >= self.required {
            self.count = 0;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u32 = VK_LCONTROL;

    fn tap(tracker: &mut CtrlTracker, time: u32) -> bool {
        let fired = tracker.key_event(C, 0x1D, true, time);
        tracker.key_event(C, 0x1D, false, time + 30);
        fired
    }

    #[test]
    fn five_quick_presses_fire_on_the_fifth() {
        let mut tracker = CtrlTracker::new(5, 450);
        let results: Vec<bool> = (0..5).map(|i| tap(&mut tracker, 1000 + i * 150)).collect();
        assert_eq!(results, [false, false, false, false, true]);
    }

    #[test]
    fn counts_start_over_after_firing() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..5 {
            tap(&mut tracker, 1000 + i * 100);
        }
        // The sixth press is the first of a new sequence.
        assert!(!tap(&mut tracker, 1600));
        for i in 1..4 {
            assert!(!tap(&mut tracker, 1600 + i * 100));
        }
        assert!(tap(&mut tracker, 2000));
    }

    #[test]
    fn a_slow_press_restarts_the_count() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..4 {
            tap(&mut tracker, 1000 + i * 100);
        }
        // Too long a pause: this press counts as the first of a new run.
        assert!(!tap(&mut tracker, 3000));
        for i in 1..4 {
            assert!(!tap(&mut tracker, 3000 + i * 100));
        }
        assert!(tap(&mut tracker, 3400));
    }

    #[test]
    fn another_key_in_between_cancels() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..3 {
            tap(&mut tracker, 1000 + i * 100);
        }
        tracker.key_event(0x43, 0x2E, true, 1350); // C
        tracker.key_event(0x43, 0x2E, false, 1380);
        assert!(!tap(&mut tracker, 1400));
        assert!(!tap(&mut tracker, 1500));
    }

    #[test]
    fn ctrl_c_style_shortcuts_never_trigger() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..20 {
            let t = 1000 + i * 200;
            assert!(!tracker.key_event(C, 0x1D, true, t));
            assert!(!tracker.key_event(0x43, 0x2E, true, t + 20));
            tracker.key_event(0x43, 0x2E, false, t + 40);
            tracker.key_event(C, 0x1D, false, t + 60);
        }
    }

    #[test]
    fn holding_ctrl_does_not_count_repeats() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..50 {
            assert!(!tracker.key_event(C, 0x1D, true, 1000 + i * 30));
        }
    }

    #[test]
    fn altgr_is_ignored() {
        let mut tracker = CtrlTracker::new(5, 450);
        for i in 0..10 {
            let t = 1000 + i * 100;
            assert!(!tracker.key_event(C, ALTGR_FAKE_CTRL_SCAN, true, t));
            tracker.key_event(C, ALTGR_FAKE_CTRL_SCAN, false, t + 20);
        }
    }

    #[test]
    fn left_and_right_ctrl_both_count() {
        let mut tracker = CtrlTracker::new(4, 450);
        assert!(!tap(&mut tracker, 1000));
        tracker.key_event(VK_RCONTROL, 0x1D, true, 1100);
        tracker.key_event(VK_RCONTROL, 0x1D, false, 1130);
        assert!(!tap(&mut tracker, 1200));
        assert!(tap(&mut tracker, 1300));
    }

    #[test]
    fn works_across_tick_counter_wraparound() {
        let mut tracker = CtrlTracker::new(3, 450);
        let start = u32::MAX - 100;
        assert!(!tap(&mut tracker, start));
        assert!(!tap(&mut tracker, start.wrapping_add(150)));
        assert!(tap(&mut tracker, start.wrapping_add(300)));
    }

    #[test]
    fn at_least_two_presses_are_required() {
        let mut tracker = CtrlTracker::new(1, 450);
        assert!(!tap(&mut tracker, 1000));
        assert!(tap(&mut tracker, 1100));
    }
}
