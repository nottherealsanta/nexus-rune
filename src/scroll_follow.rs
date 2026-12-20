//! The timeline's follow decision, shared with tests (NSH `scroll-follow.ts`).
//!
//! Rune's `stick_bottom` viewport does most of this natively: an upward wheel, trackpad or touch
//! move detaches it, and landing near the end re-arms it (`runtime/scroll`). These pure helpers
//! keep the exact NSH rules — leaving follow on any upward move while there is unseen content,
//! resuming within `END_SLOP` of the end, streaming slack not counting as content — available to
//! the client and testable without a window.

pub const END_SLOP: f32 = 24.0;

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedScroll {
    pub offset: f32,
    pub follow: bool,
}

#[derive(Debug)]
struct Viewport {
    session: String,
    restoring: Option<SavedScroll>,
    max: Option<f32>,
}

/// Live scroll observations are kept outside the view state because Rune's scroll watcher is
/// called without a mutable application state or transaction.
#[derive(Debug, Default)]
pub struct Memory {
    pub sessions: HashMap<String, SavedScroll>,
    viewports: HashMap<String, Viewport>,
    /// Viewports a hand scroll moved since the last frame that read it.
    manual: std::collections::HashSet<String>,
}

impl Memory {
    pub fn leave(&mut self, scope: &str) {
        self.viewports.remove(scope);
        self.manual.remove(scope);
    }

    /// Remember that the reader moved this viewport by hand in this frame.
    pub fn note_manual(&mut self, scope: &str) {
        self.manual.insert(scope.to_owned());
    }

    /// A navigation action (for example, a message-rail jump) explicitly leaves the live tail.
    pub fn detach(&mut self, scope: &str) {
        let Some(session) = self.viewports.get(scope).map(|v| v.session.clone()) else { return };
        if let Some(saved) = self.sessions.get_mut(&session) { saved.follow = false; }
    }

    /// Explicitly resume following after a jump-to-latest action.
    pub fn attach(&mut self, scope: &str) {
        let Some(session) = self.viewports.get(scope).map(|v| v.session.clone()) else { return };
        if let Some(saved) = self.sessions.get_mut(&session) { saved.follow = true; }
    }

    /// Whether a hand scroll moved this viewport since the last read.
    pub fn take_manual(&mut self, scope: &str) -> bool {
        self.manual.remove(scope)
    }

    pub fn retain_viewports(&mut self, visible: &HashMap<String, String>) {
        self.viewports
            .retain(|scope, viewport| visible.get(scope) == Some(&viewport.session));
        self.manual.retain(|scope| visible.contains_key(scope));
    }

    /// A prompt anchor owns the viewport's position instead of the saved scroll restore.
    pub fn forget_restoring(&mut self, scope: &str) {
        if let Some(viewport) = self.viewports.get_mut(scope) { viewport.restoring = None; }
    }

    /// Called once a session's actual history has been laid out, not for its loading spinner.
    pub fn show(&mut self, scope: &str, session: &str) -> Option<SavedScroll> {
        if self
            .viewports
            .get(scope)
            .is_some_and(|v| v.session == session)
        {
            return None;
        }
        let saved = self.sessions.get(session).copied();
        self.viewports.insert(
            scope.to_owned(),
            Viewport {
                session: session.to_owned(),
                restoring: saved,
                max: None,
            },
        );
        self.sessions
            .entry(session.to_owned())
            .or_insert(SavedScroll {
                offset: 0.0,
                follow: true,
            });
        saved
    }

    pub fn observe(&mut self, scope: &str, session: &str, pos: rune::ScrollPos) {
        let Some(viewport) = self
            .viewports
            .get_mut(scope)
            .filter(|v| v.session == session)
        else {
            return;
        };
        let y = pos.offset[1].clamp(0.0, pos.max[1].max(0.0));
        let resized = viewport
            .max
            .is_some_and(|max| (max - pos.max[1]).abs() > 0.5);
        viewport.max = Some(pos.max[1]);
        if let Some(saved) = viewport.restoring {
            let target = if saved.follow {
                pos.max[1]
            } else {
                saved.offset.min(pos.max[1])
            };
            if (y - target).abs() > 0.5 {
                return;
            }
            viewport.restoring = None;
            self.sessions.insert(
                session.to_owned(),
                SavedScroll {
                    offset: y,
                    follow: saved.follow,
                },
            );
            return;
        }
        let Some(saved) = self.sessions.get_mut(session) else {
            return;
        };
        let moved = (saved.offset - y).abs() > 0.5;
        if moved
            && pos.source != rune::ScrollSource::None
            && (!resized || pos.source == rune::ScrollSource::Direct)
        {
            if y < saved.offset - 0.5 {
                saved.follow = false;
            } else if pos.max[1] - y <= END_SLOP {
                saved.follow = true;
            }
        }
        saved.offset = y;
    }
}

/// A queued follow may only move the session it was queued for, by a reader still following.
pub fn may_follow_queued(queued_session: &str, current_session: &str, following: bool) -> bool {
    following && queued_session == current_session
}

/// How much unseen content sits below the viewport; streaming adds empty space after the last
/// row, which is not unseen content.
pub fn timeline_end_gap(content_h: f32, y: f32, view_h: f32, slack: f32) -> f32 {
    (content_h - slack - y - view_h).max(0.0)
}

/// Whether a scroll leaves follow on, with the NSH rules (an upward move detaches, a downward
/// move near the end re-attaches, and short content is always at its end).
pub struct Scroll {
    pub y: f32,
    pub last_y: f32,
    pub gap: f32,
    pub following: bool,
    pub content_h: f32,
    pub view_h: f32,
    pub resume_gap: Option<f32>,
}

pub fn follows_after_scroll(m: &Scroll) -> bool {
    let up = m.y < m.last_y - 0.5;
    let down = m.y > m.last_y + 0.5;
    if up && m.gap > 0.5 { return false; }
    if down && m.resume_gap.unwrap_or(m.gap) <= END_SLOP { return true; }
    if m.content_h <= m.view_h { return true; }
    m.following
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(y: f32, max: f32, source: rune::ScrollSource) -> rune::ScrollPos {
        let mut pos = rune::ScrollPos::default();
        pos.offset[1] = y;
        pos.max[1] = max;
        pos.source = source;
        pos
    }

    #[test]
    fn sessions_restore_independently_and_ignore_the_old_viewport_during_loading() {
        let mut memory = Memory::default();
        assert_eq!(memory.show("timeline", "a"), None);
        memory.observe(
            "timeline",
            "a",
            pos(800.0, 800.0, rune::ScrollSource::Programmatic),
        );
        memory.observe(
            "timeline",
            "a",
            pos(300.0, 800.0, rune::ScrollSource::Direct),
        );
        memory.leave("timeline");
        assert_eq!(memory.show("timeline", "b"), None);
        memory.observe("timeline", "a", pos(0.0, 0.0, rune::ScrollSource::None));
        memory.observe(
            "timeline",
            "b",
            pos(1000.0, 1000.0, rune::ScrollSource::Programmatic),
        );
        assert_eq!(
            memory.show("timeline", "a"),
            Some(SavedScroll {
                offset: 300.0,
                follow: false
            })
        );
        memory.observe("timeline", "a", pos(0.0, 800.0, rune::ScrollSource::None));
        assert_eq!(memory.sessions["a"].offset, 300.0);
        memory.observe(
            "timeline",
            "a",
            pos(300.0, 800.0, rune::ScrollSource::Programmatic),
        );
        assert_eq!(
            memory.show("timeline", "b"),
            Some(SavedScroll {
                offset: 1000.0,
                follow: true
            })
        );
        memory.observe(
            "timeline",
            "b",
            pos(1200.0, 1200.0, rune::ScrollSource::Programmatic),
        );
        assert_eq!(
            memory.sessions["b"],
            SavedScroll {
                offset: 1200.0,
                follow: true
            }
        );
    }

    #[test]
    fn explicit_navigation_detaches_the_active_session_from_the_tail() {
        let mut memory = Memory::default();
        memory.show("timeline", "a");
        assert!(memory.sessions["a"].follow);
        memory.detach("timeline");
        assert!(!memory.sessions["a"].follow);
    }

    #[test]
    fn a_queued_follow_cannot_move_a_different_session_or_a_reader_who_stopped_following() {
        assert!(may_follow_queued("one", "one", true));
        assert!(!may_follow_queued("one", "two", true));
        assert!(!may_follow_queued("one", "one", false));
    }

    #[test]
    fn a_hand_scroll_is_reported_once_for_the_frame_that_reads_it() {
        let mut memory = Memory::default();
        memory.note_manual("timeline");
        assert!(memory.take_manual("timeline"));
        assert!(!memory.take_manual("timeline"));
        memory.note_manual("timeline");
        memory.leave("timeline");
        assert!(!memory.take_manual("timeline"));
    }

    #[test]
    fn streaming_slack_is_not_mistaken_for_unseen_content() {
        assert_eq!(timeline_end_gap(1200.0, 500.0, 500.0, 200.0), 0.0);
        assert_eq!(timeline_end_gap(1200.0, 400.0, 500.0, 200.0), 100.0);
        let base = Scroll { y: 500.0, last_y: 490.0, gap: 200.0, resume_gap: Some(0.0), following: false, content_h: 1200.0, view_h: 500.0 };
        assert!(follows_after_scroll(&base));
        assert!(!follows_after_scroll(&Scroll { last_y: 510.0, following: true, ..base }));
    }

    #[test]
    fn scrolling_up_leaves_follow_and_returning_near_the_end_resumes_it() {
        let base = Scroll { y: 1000.0, last_y: 1000.0, gap: 800.0, resume_gap: None, following: false, content_h: 5000.0, view_h: 768.0 };
        // Content grew while the offset stayed: the reader stays where they are.
        assert!(!follows_after_scroll(&Scroll { gap: 1600.0, ..base }));
        // A one-pixel upward move leaves follow; only returning near the end resumes it.
        assert!(!follows_after_scroll(&Scroll { last_y: 1001.0, ..base }));
        assert!(follows_after_scroll(&Scroll { y: 4900.0, last_y: 4800.0, gap: 10.0, ..base }));
        // Short content is always at its end.
        assert!(follows_after_scroll(&Scroll { following: true, gap: 0.0, content_h: 400.0, ..base }));
    }
}
