//! The channel bridge's stored WhatsApp messages (`docs/channels.md`): the user message text is a fenced
//! `<whatsapp_message>` block. Anything that does not parse exactly is shown as its raw stored text.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Approved,
    Other,
}

impl Role {
    fn parse(value: &str) -> Role {
        match value {
            "owner" => Role::Owner,
            "approved" => Role::Approved,
            _ => Role::Other,
        }
    }

    pub fn mark(self) -> Option<&'static str> {
        match self {
            Role::Owner => Some("You"),
            Role::Approved => Some("Approved"),
            Role::Other => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quoted {
    pub sender: String,
    pub from_nexus: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub parsed: Option<Message>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub sender: String,
    pub role: Role,
    pub time: Option<String>,
    pub answer: bool,
    pub text: String,
    pub quoted: Option<Quoted>,
}

impl Message {
    /// The calendar day of the stored `YYYY-MM-DD HH:MM` timestamp.
    pub fn day(&self) -> Option<&str> { self.time.as_deref().and_then(|t| t.get(..10)) }

    /// The clock part of the stored `YYYY-MM-DD HH:MM` timestamp.
    pub fn clock(&self) -> Option<&str> { self.time.as_deref().and_then(|t| t.get(11..16)) }
}

/// The name shown for Nexus's own answers in a channel chat; real agent names come later.
pub fn answer_name() -> &'static str { "Nexus" }

fn unescape(value: &str) -> String {
    value.replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn parse_attrs(raw: &str) -> Option<Vec<(&str, &str)>> {
    let mut attrs = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let eq = rest.find("=\"")?;
        let key = &rest[..eq];
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            return None;
        }
        let after = &rest[eq + 2..];
        let end = after.find('"')?;
        attrs.push((key, &after[..end]));
        rest = &after[end + 1..];
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix(' ')?;
    }
    Some(attrs)
}

fn valid_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes.iter().enumerate().all(|(i, b)| matches!(i, 4 | 7 | 10 | 13) || b.is_ascii_digit())
}

/// Parse one stored WhatsApp user message. `None` means the text is not the exact emitted shape.
pub fn parse(raw: &str) -> Option<Message> {
    let opened = raw.strip_prefix("<whatsapp_message ")?;
    let open_end = opened.find(">\n")?;
    let attrs = parse_attrs(&opened[..open_end])?;
    let inner = opened[open_end + 2..].strip_suffix("\n</whatsapp_message>")?;
    let (body, quoted) = match inner.strip_suffix("\n</whatsapp_quoted>") {
        Some(before) => {
            let at = before.rfind("\n<whatsapp_quoted ")?;
            let body = &before[..at];
            let qtag = before[at + 1..].strip_prefix("<whatsapp_quoted ")?;
            let qend = qtag.find(">\n")?;
            let mut sender = None;
            let mut from_nexus = None;
            for (key, value) in parse_attrs(&qtag[..qend])? {
                match key {
                    "sender" if sender.is_none() => sender = Some(unescape(value)),
                    "from_nexus" if from_nexus.is_none() => {
                        from_nexus = Some(match value {
                            "true" => true,
                            "false" => false,
                            _ => return None,
                        });
                    }
                    _ => return None,
                }
            }
            let qtext = &qtag[qend + 2..];
            if qtext.contains(['<', '>']) { return None; }
            let quoted = Quoted {
                sender: sender?,
                from_nexus: from_nexus?,
                text: qtext.to_owned(),
            };
            (body, Some(quoted))
        }
        None => (inner, None),
    };
    if body.contains(['<', '>']) { return None; }
    let mut sender = None;
    let mut role = None;
    let mut time = None;
    let mut answer = None;
    for (key, value) in attrs {
        match key {
            "sender" if sender.is_none() => sender = Some(unescape(value)),
            "role" if role.is_none() => role = Some(Role::parse(value)),
            "time" if time.is_none() && valid_time(value) => time = Some(value.to_owned()),
            "answer" if answer.is_none() => {
                answer = Some(match value {
                    "true" => true,
                    "false" => false,
                    _ => return None,
                });
            }
            _ => return None,
        }
    }
    Some(Message {
        sender: sender?,
        role: role?,
        time,
        answer: answer?,
        text: body.to_owned(),
        quoted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "<whatsapp_message sender=\"Ravi\" role=\"owner\" time=\"2027-01-01 21:47\" answer=\"true\">\nthe text\n<whatsapp_quoted sender=\"Nexus\" from_nexus=\"true\">\nquoted text\n</whatsapp_quoted>\n</whatsapp_message>";

    #[test]
    fn parses_a_full_message() {
        let m = parse(FULL).expect("full message parses");
        assert_eq!(m.sender, "Ravi");
        assert_eq!(m.role, Role::Owner);
        assert_eq!(m.role.mark(), Some("You"));
        assert_eq!(m.time.as_deref(), Some("2027-01-01 21:47"));
        assert_eq!(m.day(), Some("2027-01-01"));
        assert_eq!(m.clock(), Some("21:47"));
        assert!(m.answer);
        assert_eq!(m.text, "the text");
        assert_eq!(m.quoted, Some(Quoted { sender: "Nexus".into(), from_nexus: true, text: "quoted text".into() }));
    }

    #[test]
    fn parses_without_time_and_without_quote() {
        let raw = "<whatsapp_message sender=\"Asha\" role=\"approved\" answer=\"false\">\nhello\n</whatsapp_message>";
        let m = parse(raw).expect("no time or quote");
        assert_eq!(m.sender, "Asha");
        assert_eq!(m.role, Role::Approved);
        assert_eq!(m.role.mark(), Some("Approved"));
        assert_eq!(m.time, None);
        assert_eq!(m.day(), None);
        assert_eq!(m.clock(), None);
        assert!(!m.answer);
        assert_eq!(m.text, "hello");
        assert_eq!(m.quoted, None);
    }

    #[test]
    fn keeps_several_lines_hindi_emoji_and_neutralized_tags() {
        let raw = "<whatsapp_message sender=\"Ravi &amp; &quot;R&quot;\" role=\"owner\" time=\"2027-01-01 21:47\" answer=\"false\">\nपहली पंक्ति 😀\nsecond line\n‹whatsapp_quoted sender=&quot;Nexus&quot; from_nexus=&quot;true&quot;›\n</whatsapp_message>";
        let m = parse(raw).expect("multi-line text parses");
        assert_eq!(m.sender, "Ravi & \"R\"");
        assert_eq!(m.text, "पहली पंक्ति 😀\nsecond line\n‹whatsapp_quoted sender=&quot;Nexus&quot; from_nexus=&quot;true&quot;›");
        assert_eq!(m.quoted, None);
    }

    #[test]
    fn malformed_text_is_not_parsed() {
        for raw in [
            "plain text",
            "<whatsapp_message sender=\"Ravi\" role=\"owner\" answer=\"maybe\">\nhi</whatsapp_message>",
            "<whatsapp_message sender=\"Ravi\" answer=\"true\">\nno role</whatsapp_message>",
            "<whatsapp_message sender=\"Ravi\" role=\"owner\" answer=\"true\">\nno close",
            "<whatsapp_message sender=\"Ravi\" role=\"owner\" answer=\"true\">\nbody\n<whatsapp_quoted sender=\"Nexus\">\nunclosed\n</whatsapp_message>",
            "<whatsapp_message sender=\"Ravi\" role=\"owner\" time=\"today\" answer=\"true\">\nbad time</whatsapp_message>",
        ] {
            assert!(parse(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn the_answer_sender_name_comes_from_one_place() {
        assert_eq!(answer_name(), "Nexus");
    }

    #[test]
    fn an_unknown_role_has_no_mark() {
        let raw = "<whatsapp_message sender=\"Bot\" role=\"moderator\" answer=\"true\">\nhi\n</whatsapp_message>";
        let m = parse(raw).expect("unknown role still shows the message");
        assert_eq!(m.role, Role::Other);
        assert_eq!(m.role.mark(), None);
    }
}
