use crate::app::State;

#[derive(Clone, Copy)]
enum Kind { Desktop, Web, Phone }

fn kind(phone: bool, web: bool) -> Kind {
    if phone { Kind::Phone } else if web { Kind::Web } else { Kind::Desktop }
}

impl Kind {
    fn index(self) -> usize { match self { Self::Desktop => 0, Self::Web => 1, Self::Phone => 2 } }
    fn name(self) -> &'static str {
        match self { Self::Desktop => "rune-desktop", Self::Web => "rune-web", Self::Phone => "rune-phone" }
    }
}

#[derive(Default)]
pub(crate) struct Throttle([Option<f64>; 3]);

impl Throttle {
    fn take(&mut self, kind: Kind, now: f64) -> bool {
        let last = &mut self.0[kind.index()];
        if last.is_some_and(|t| now - t < 30.0) { return false; }
        *last = Some(now);
        true
    }
}

pub(crate) fn active(s: &mut State) {
    let kind = kind(s.is_phone(), cfg!(target_arch = "wasm32"));
    if !s.presence.take(kind, crate::fmt::now()) { return; }
    crate::net::send(&s.handle, "POST", "/api/presence", Some(serde_json::json!({"client": kind.name(), "active": true})), |_: &mut State, _, _| {});
}

pub(crate) fn focus(s: &mut State, focused: bool, tx: &mut rune::Tx) {
    if focused { active(s); }
    crate::wake::focus(s, focused);
    crate::editor::tabs::on_window_focus(s, focused);
    let _ = tx;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_follows_layout_before_target() {
        assert_eq!(kind(false, false).name(), "rune-desktop");
        assert_eq!(kind(false, true).name(), "rune-web");
        assert_eq!(kind(true, true).name(), "rune-phone");
        assert_eq!(kind(true, false).name(), "rune-phone");
    }

    #[test]
    fn throttle_is_per_kind_and_allows_boundary() {
        let mut t = Throttle::default();
        assert!(t.take(Kind::Web, 100.0));
        assert!(!t.take(Kind::Web, 129.99));
        assert!(t.take(Kind::Phone, 101.0));
        assert!(t.take(Kind::Web, 130.0));
        assert!(!t.take(Kind::Web, 130.0));
        assert!(!t.take(Kind::Web, 50.0));
    }
}
