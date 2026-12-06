//! The timeline's follow decision, shared with tests (NSH `scroll-follow.ts`).
//!
//! Rune's `stick_bottom` viewport does most of this natively: an upward wheel, trackpad or touch
//! move detaches it, and landing near the end re-arms it (`runtime/scroll`). These pure helpers
//! keep the exact NSH rules — leaving follow on any upward move while there is unseen content,
//! resuming within `END_SLOP` of the end, streaming slack not counting as content — available to
//! the client and testable without a window.

pub const END_SLOP: f32 = 24.0;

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

    #[test]
    fn a_queued_follow_cannot_move_a_different_session_or_a_reader_who_stopped_following() {
        assert!(may_follow_queued("one", "one", true));
        assert!(!may_follow_queued("one", "two", true));
        assert!(!may_follow_queued("one", "one", false));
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
