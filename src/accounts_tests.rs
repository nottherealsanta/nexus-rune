use super::*;
use crate::app::CatalogModel;

fn state() -> State {
    let mut s = State::new(
        rune::App::new(rune::AppSpec::new(
            "Test",
            (800.0, 600.0),
            || unreachable!(),
            |_, _| rune::el(),
        ))
        .handle(),
    );
    s.settings_data.insert("provider", json!([
        {"id": "claude", "label": "Claude", "base": "claude", "account": 1, "state": "active"},
        {"id": "claude-2", "label": "Claude 2", "base": "claude", "account": 2, "state": "active"},
    ]));
    for id in ["claude", "claude-2"] {
        let r = format!("{id}/sonnet");
        s.catalog.insert(
            r.clone(),
            CatalogModel {
                name: "Sonnet".into(),
                provider: id.into(),
                context: 0,
                efforts: Vec::new(),
                zmx: false,
                input_cost: None,
                output_cost: None,
                cache_read_cost: None,
                tiers: Vec::new(),
            },
        );
        s.catalog_order.push(r);
    }
    s
}

#[test]
fn only_an_extra_account_changes_how_a_model_reads() {
    let s = state();
    assert_eq!(
        (
            s.model_name("claude/sonnet"),
            s.model_name("claude-2/sonnet")
        ),
        ("Sonnet".into(), "Sonnet · Claude 2".into())
    );
    assert_eq!(s.plain_model_name("claude-2/sonnet"), "Sonnet");
    assert_eq!(
        (provider_text(&s, "claude"), provider_text(&s, "claude-2")),
        ("claude".into(), "Claude 2".into())
    );
    assert_eq!(ref_text(&s, "claude-2/sonnet"), "Claude 2/sonnet");
    assert_eq!(ref_text(&s, "claude/sonnet"), "claude/sonnet");
}

#[test]
fn a_removed_accounts_old_ref_keeps_its_base_and_shows_its_id() {
    let s = state();
    assert_eq!(base(&s, "claude-7"), "claude");
    assert_eq!(s.model_name("claude-7/sonnet"), "sonnet · claude-7");
    assert_eq!(base(&s, "a-custom-endpoint-2"), "a-custom-endpoint-2");
}

#[test]
fn icons_follow_the_base() {
    let s = state();
    assert!(std::ptr::eq(
        crate::icons::provider_mark(&base(&s, "claude-2")),
        crate::icons::provider_mark("claude")
    ));
}

#[test]
fn an_older_core_leaves_every_id_as_its_own_base() {
    let mut s = state();
    s.settings_data
        .insert("provider", json!([{"id": "claude", "label": "Claude"}]));
    assert_eq!(base(&s, "claude"), "claude");
    assert_eq!(base(&s, "claude-2"), "claude-2");
    assert!(!is_pending(row_of(&s, "claude").unwrap()));
}

#[test]
fn account_events_rename_and_remove_and_close_the_open_details() {
    let mut s = state();
    s.account_ui
        .models
        .insert("claude-2".into(), ("claude".into(), "Claude 2".into()));
    s.settings_data.get_mut("provider").unwrap()[1]["label"] = json!("Claude 2");
    s.provider_detail = Some("claude-2".into());
    s.account_ui.rename = Some(TextEdit::new("x"));
    event(
        &mut s,
        &json!({"data": {"provider": "claude-2", "base": "claude", "label": "Work", "action": "renamed"}}),
    );
    assert_eq!(s.account_ui.models["claude-2"].1, "Work");
    assert_eq!(s.provider_detail.as_deref(), Some("claude-2"));
    event(
        &mut s,
        &json!({"data": {"provider": "claude-2", "base": "claude", "label": "Work", "action": "removed"}}),
    );
    assert!(
        s.provider_detail.is_none()
            && s.account_ui.rename.is_none()
            && row_of(&s, "claude-2").is_none()
    );
}
