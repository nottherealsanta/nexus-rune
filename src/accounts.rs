//! Several accounts per provider. An extra account is a provider instance (`claude-2`): its `base` (`claude`)
//! decides the icon and catalog, its label ("Claude 2") is what the UI shows. The first account is unchanged.

use std::collections::HashMap;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::TextInput;
use serde_json::{Value, json};

use crate::app::State;
use crate::net;
use crate::theme::{Tokens, settings_kit};
use crate::ui::{BASE, META};

const NAME_LIMIT: usize = 40;
const RENAME_KEY: &str = "account-rename-input";

#[derive(Default)]
pub struct Ui {
    /// An account request is running: its buttons are disabled.
    pub busy: bool,
    pub rename: Option<TextEdit>,
    pub error: Option<String>,
    /// Provider id to (base, label), from the model catalog.
    pub models: HashMap<String, (String, String)>,
}

fn rows(s: &State) -> impl Iterator<Item = &Value> {
    s.settings_data
        .get("provider")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

pub fn row_of<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    rows(s).find(|p| p["id"] == id)
}

pub fn is_pending(p: &Value) -> bool {
    p["state"] == "pending"
}

pub fn base(s: &State, id: &str) -> String {
    if let Some(p) = row_of(s, id) {
        return p["base"].as_str().unwrap_or(id).to_owned();
    }
    if let Some((base, _)) = s.account_ui.models.get(id) {
        return base.clone();
    }
    // A removed account is in neither list, but sessions still name it.
    match id.rsplit_once('-') {
        Some((base, n))
            if n.parse::<u32>().is_ok_and(|n| n >= 2)
                && row_of(s, base).is_some_and(|p| p["base"] == base) =>
        {
            base.to_owned()
        }
        _ => id.to_owned(),
    }
}

/// The label of an extra account; `None` for a first account, whose text does not change.
pub fn extra_label(s: &State, id: &str) -> Option<String> {
    if base(s, id) == id {
        return None;
    }
    let listed = row_of(s, id)
        .and_then(|p| p["label"].as_str())
        .map(str::to_owned)
        .or_else(|| s.account_ui.models.get(id).map(|(_, label)| label.clone()));
    Some(listed.unwrap_or_else(|| id.to_owned()))
}

/// What to show where a model ref's provider id is shown.
pub fn provider_text(s: &State, id: &str) -> String {
    extra_label(s, id).unwrap_or_else(|| id.to_owned())
}

/// A raw model ref as shown: `Claude 2/sonnet` for an extra account.
pub fn ref_text(s: &State, r: &str) -> String {
    match r.split_once('/') {
        Some((id, name)) => format!("{}/{name}", provider_text(s, id)),
        None => r.to_owned(),
    }
}

/// The label of the extra account a model ref belongs to.
pub fn ref_account(s: &State, r: &str) -> Option<String> {
    extra_label(s, r.split_once('/')?.0)
}

/// Read the provider rows, so account names are known before Settings opens.
pub fn load(s: &mut State) {
    net::send(
        &s.handle,
        "GET",
        "/api/provider",
        None,
        |s: &mut State, r, _| {
            let Ok(v) = r else { return };
            if !v.is_array() || s.settings_data.get("provider") == Some(&v) {
                return;
            }
            s.settings_data.insert("provider", v);
            if s.provider_detail
                .as_ref()
                .is_some_and(|id| row_of(s, id).is_none())
            {
                close_detail(s);
            }
            s.model.bump();
        },
    );
}

/// Accounts or sign-ins changed: providers, models and any usage on hand are stale.
pub fn refresh(s: &mut State) {
    load(s);
    crate::app::reload_catalog(s);
    refresh_usage(s);
}

pub fn refresh_usage(s: &mut State) {
    if s.usage.is_none() {
        return;
    }
    net::send(
        &s.handle,
        "GET",
        "/api/usage",
        None,
        |s: &mut State, r, _| {
            if let Ok(v) = r {
                s.usage = Some(v);
                s.model.bump();
            }
        },
    );
}

fn close_detail(s: &mut State) {
    s.provider_detail = None;
    s.provider_keying = false;
    s.provider_key = TextEdit::new("");
    s.settings_confirm = None;
    s.account_ui.rename = None;
    s.account_ui.error = None;
}

fn drop_row(s: &mut State, id: &str) {
    if let Some(list) = s
        .settings_data
        .get_mut("provider")
        .and_then(Value::as_array_mut)
    {
        list.retain(|p| p["id"] != id);
    }
    s.account_ui.models.remove(id);
    s.provider_logins.remove(id);
    if s.provider_detail.as_deref() == Some(id) {
        close_detail(s);
    }
    s.model.bump();
}

/// A `provider.account` event.
pub fn event(s: &mut State, event: &Value) {
    let data = &event["data"];
    if let Some(id) = data["provider"].as_str() {
        if data["action"] == "removed" {
            drop_row(s, id);
        } else if let (Some(base), Some(label)) = (data["base"].as_str(), data["label"].as_str())
            && let Some(entry) = s.account_ui.models.get_mut(id)
        {
            *entry = (base.to_owned(), label.to_owned());
        }
    }
    refresh(s);
}

/// Close the rename field, if open.
pub fn cancel_rename(s: &mut State) -> bool {
    s.account_ui.error = None;
    s.account_ui.rename.take().is_some()
}

pub fn add(s: &mut State, origin: &str) {
    if s.account_ui.busy {
        return;
    }
    s.account_ui.busy = true;
    let (origin, base) = (origin.to_owned(), base(s, origin));
    net::send(
        &s.handle,
        "POST",
        format!("/api/provider/{base}/account"),
        None,
        move |s: &mut State, r, _| {
            s.account_ui.busy = false;
            match r {
                Ok(v) => added(s, &origin, &base, v),
                Err(e) => s.notice = Some(e),
            }
        },
    );
}

fn added(s: &mut State, origin: &str, base: &str, row: Value) {
    let Some(id) = row["id"].as_str().map(str::to_owned) else {
        return;
    };
    if let Some(list) = s
        .settings_data
        .get_mut("provider")
        .and_then(Value::as_array_mut)
        && !list.iter().any(|p| p["id"] == id.as_str())
    {
        let at = list
            .iter()
            .rposition(|p| p["id"] == base || p["base"] == base)
            .map_or(list.len(), |i| i + 1);
        list.insert(at, row);
    }
    if s.provider_detail.as_deref() == Some(origin) {
        crate::settings::open_provider(s, id);
    }
    load(s);
}

fn save_name(s: &mut State, id: &str) {
    if s.account_ui.busy {
        return;
    }
    let Some(label) = s
        .account_ui
        .rename
        .as_ref()
        .map(|e| e.text.trim().to_owned())
    else {
        return;
    };
    s.account_ui.busy = true;
    s.account_ui.error = None;
    let id = id.to_owned();
    net::send(
        &s.handle,
        "PATCH",
        format!("/api/provider/{id}/account"),
        Some(json!({"label": label})),
        move |s: &mut State, r, _| {
            s.account_ui.busy = false;
            match r {
                Ok(v) => renamed(s, &id, v),
                Err(e) => s.account_ui.error = Some(e),
            }
        },
    );
}

fn renamed(s: &mut State, id: &str, updated: Value) {
    if let (Some(entry), Some(label)) = (s.account_ui.models.get_mut(id), updated["label"].as_str())
    {
        entry.1 = label.to_owned();
    }
    if let Some(list) = s
        .settings_data
        .get_mut("provider")
        .and_then(Value::as_array_mut)
        && let Some(p) = list.iter_mut().find(|p| p["id"] == id)
    {
        *p = updated;
    }
    if s.provider_detail.as_deref() == Some(id) {
        s.account_ui.rename = None;
    }
    refresh(s);
}

fn ask_remove(s: &mut State, id: &str, label: &str) {
    s.confirm = Some(crate::commands::Confirm::new(
        format!("Remove {label}?"),
        "Its sign-in is deleted. Sessions that use it need another model.",
        "Remove",
        crate::commands::ConfirmRun::RemoveAccount(id.to_owned()),
    ));
}

/// The confirmed removal.
pub fn remove(s: &mut State, id: String, token: u64) {
    net::send(
        &s.handle,
        "DELETE",
        format!("/api/provider/{id}/account"),
        None,
        move |s: &mut State, r, _| {
            let ok = r.is_ok();
            crate::commands::confirm_done(s, token, r.map(|_| ()));
            if ok {
                drop_row(s, &id);
                refresh(s);
            }
        },
    );
}

/// "Cancel" on a pending account: drop it.
fn discard(s: &mut State, id: &str) {
    if s.account_ui.busy {
        return;
    }
    s.account_ui.busy = true;
    let id = id.to_owned();
    net::send(
        &s.handle,
        "DELETE",
        format!("/api/provider/{id}/login"),
        None,
        move |s: &mut State, r, _| {
            s.account_ui.busy = false;
            match r {
                Ok(_) => {
                    drop_row(s, &id);
                    refresh(s);
                }
                Err(e) => s.notice = Some(e),
            }
        },
    );
}

fn button(
    label: &str,
    key: &str,
    t: &Tokens,
    busy: bool,
    on: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    crate::settings::secondary_action(label.to_owned(), key.to_owned(), t, !busy, on)
        .focusable(!busy)
        .press_on_return()
}

/// The account actions under a provider's sign-in controls. An older Core gets none; the phone only "Cancel".
pub fn detail(s: &State, p: &Value, t: &Tokens) -> Option<El> {
    let id = p["id"].as_str()?.to_owned();
    let base = p["base"].as_str()?;
    let busy = s.account_ui.busy;
    if is_pending(p) {
        // A running sign-in has "Cancel sign-in", which drops the account too.
        let signing = s
            .provider_logins
            .get(&id)
            .and_then(|v| v["status"].as_str())
            == Some("pending");
        if signing || s.provider_keying {
            return None;
        }
        return Some(
            row().child(button("Cancel", "account-discard", t, busy, move |s, _| {
                discard(s, &id)
            })),
        );
    }
    if s.is_phone() {
        return None;
    }
    let extra = base != id;
    let label = p["label"].as_str().unwrap_or(&id).to_owned();
    if let Some(edit) = s.account_ui.rename.as_ref().filter(|_| extra) {
        let (save_id, enter_id) = (id.clone(), id.clone());
        let input = TextInput::new(edit)
            .label("Account name")
            .text_style(BASE)
            .on_edit(|s: &mut State| s.account_ui.rename.get_or_insert_with(|| TextEdit::new("")))
            .on_change(|s: &mut State, _| {
                let Some(e) = s.account_ui.rename.as_mut() else {
                    return;
                };
                // Cut in place: a new `TextEdit` would lose the field's focus.
                let Some((end, _)) = e.text.char_indices().nth(NAME_LIMIT) else {
                    return;
                };
                let caret = e.focus.min(end);
                e.set_selection(end, e.text.len());
                e.insert("");
                e.set_caret(caret);
            })
            .on_submit(move |s: &mut State, _| save_name(s, &enter_id))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                ev.key == rune::Key::Escape && cancel_rename(s)
            })
            .build(settings_kit(s.resolved_dark.get()))
            .key(RENAME_KEY)
            .w_full();
        let mut c = col().w_full().gap(8.0).key("account-rename").child(input);
        if let Some(error) = &s.account_ui.error {
            c = c.child(
                text(error.clone())
                    .font(META)
                    .color(t.error)
                    .wrap()
                    .key("account-rename-error"),
            );
        }
        return Some(
            c.child(
                row()
                    .gap(8.0)
                    .child(button(
                        "Save",
                        "account-rename-save",
                        t,
                        busy,
                        move |s, _| save_name(s, &save_id),
                    ))
                    .child(button(
                        "Cancel",
                        "account-rename-cancel",
                        t,
                        false,
                        |s, _| {
                            cancel_rename(s);
                        },
                    )),
            ),
        );
    }
    let mut actions = row().w_full().gap(8.0).key("account-actions");
    let mut any = false;
    if p["connected"] == true && !matches!(base, "mock" | "claude-code" | "agy") {
        let origin = id.clone();
        actions = actions.child(button(
            "Add another account",
            "account-add",
            t,
            busy,
            move |s, _| add(s, &origin),
        ));
        any = true;
    }
    if extra {
        let (remove_id, name, remove_label) = (id.clone(), label.clone(), label);
        actions = actions
            .child(button(
                "Rename",
                "account-rename-open",
                t,
                busy,
                move |s, tx| {
                    s.account_ui.rename = Some(TextEdit::new(name.clone()));
                    s.account_ui.error = None;
                    tx.focus(RENAME_KEY, false);
                },
            ))
            .child(button(
                "Remove account",
                "account-remove",
                t,
                busy,
                move |s, _| ask_remove(s, &remove_id, &remove_label),
            ));
        any = true;
    }
    any.then_some(actions)
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
