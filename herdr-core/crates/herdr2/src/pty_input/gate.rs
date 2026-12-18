//! The person's typing gate: draft tracking, held input during agent sends,
//! and the submitted-line buffer used to detect in-terminal `/clear` commands.

use super::*;

/// Longest tracked draft line; longer input (a big paste) can never be a command.
const LINE_MAX: usize = 512;

/// What a viewer chunk of human bytes turned out to be.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum HumanInput {
    /// Typing, edits, pastes, interrupts: input an agent's send must wait for.
    Active,
    /// Focus switches and mouse reports: passive terminal state, nothing to wait for.
    Passive,
    /// An escape sequence is still arriving; the chunk that completes it
    /// classifies the whole sequence.
    Pending,
}

/// Whether a completed viewer sequence only reports terminal state — a focus
/// switch or a mouse report — instead of a key. Such reports are passive: they
/// never end a draft or reset the quiet gate, and only a click may leave the
/// tracked line unmatchable (the cursor moved).
fn passive_escape(seq: &[u8]) -> bool {
    match seq {
        // Focus reporting (?1004h).
        b"\x1b[I" | b"\x1b[O" => true,
        // SGR mouse (?1006h): `\x1b[<btn;col;rowM|m`.
        _ if seq.starts_with(b"\x1b[<") => {
            matches!(seq.last(), Some(b'M' | b'm'))
                && seq[3..seq.len() - 1].iter().all(|b| b.is_ascii_digit() || *b == b';')
        }
        // X10/normal mouse (?9h/?1000h): `\x1b[M` plus three coordinate bytes.
        [0x1b, b'[', b'M', ..] => seq.len() == 6,
        // URxvt/1015 mouse: `\x1b[btn;col;rowM` (no `<`).
        _ if seq.starts_with(b"\x1b[") && seq.last() == Some(&b'M') => {
            let body = &seq[2..seq.len() - 1];
            !body.is_empty()
                && body.iter().all(|b| b.is_ascii_digit() || *b == b';')
                && body.split(|b| *b == b';').filter(|f| !f.is_empty()).count() == 3
        }
        _ => false,
    }
}

/// Whether a mouse report pressed a button: a click may move the cursor, so a
/// tracked line can no longer be matched, while motion and wheel merely observe.
/// X10 and URxvt/1015 encode every field as value + 32; SGR reports raw codes.
fn mouse_press(seq: &[u8]) -> bool {
    // 'm' terminates SGR releases; button 3 is the legacy release encoding.
    if seq.last() != Some(&b'M') {
        return false;
    }
    let field = |bytes: &[u8]| std::str::from_utf8(bytes).ok().and_then(|f| f.parse::<u32>().ok());
    let button = match seq {
        [0x1b, b'[', b'<', rest @ ..] => rest.split(|b| *b == b';').next().and_then(&field),
        [0x1b, b'[', b'M', btn, ..] => Some(u32::from(btn.saturating_sub(32))),
        _ if seq.starts_with(b"\x1b[") => {
            seq[2..seq.len() - 1].split(|b| *b == b';').next().and_then(&field).map(|code| code.saturating_sub(32))
        }
        _ => None,
    };
    // Motion (bit 32) and wheel (bit 64) only observe.
    button.is_some_and(|code| code & 0x60 == 0 && code & 0x3 != 3)
}

/// A person's typing, as it affects agent input to one terminal.
#[derive(Default)]
pub struct Gate {
    last_human: Option<Instant>,
    /// An agent's input is going in right now: viewer input waits.
    pub(super) busy: bool,
    held: Vec<u8>,
    held_human: bool,
    pub(super) draft: usize,
    pasting: bool,
    sequence: Vec<u8>,
    pub(super) draft_ended: bool,
    /// Raw bytes of the current single-line draft, for detecting submitted commands.
    /// Transient (never serialized): losing it across a restart is harmless.
    line: Vec<u8>,
    /// The line was edited mid-line (arrows/Home/End/Delete/Ctrl+W) or overflowed, so
    /// what the program finally submits cannot be reconstructed: never match it.
    line_dirty: bool,
    /// The single line the last unshifted Enter submitted, waiting to be taken.
    submitted: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SavedGate {
    last_human_ms: u64,
    #[serde(default)]
    held: Vec<u8>,
    #[serde(default)]
    held_human: bool,
    draft: usize,
    pasting: bool,
    sequence: Vec<u8>,
    draft_ended: bool,
}

impl Gate {
    pub fn snapshot(&self) -> Option<SavedGate> {
        if self.last_human.is_none() && self.held.is_empty() {
            return None;
        }
        Some(SavedGate {
            last_human_ms: self.last_human.map_or(0, |at| {
                let elapsed = at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                crate::runtime::now_ms().saturating_sub(elapsed)
            }),
            held: self.held.clone(),
            held_human: self.held_human,
            draft: self.draft,
            pasting: self.pasting,
            sequence: self.sequence.clone(),
            draft_ended: self.draft_ended,
        })
    }

    pub fn restore(saved: SavedGate) -> Self {
        let elapsed = Duration::from_millis(crate::runtime::now_ms().saturating_sub(saved.last_human_ms));
        Self {
            last_human: Instant::now().checked_sub(elapsed),
            held: saved.held,
            held_human: saved.held_human,
            draft: saved.draft,
            pasting: saved.pasting,
            sequence: saved.sequence,
            draft_ended: saved.draft_ended,
            ..Self::default()
        }
    }

    pub fn has_draft(&self) -> bool {
        self.draft > 0
    }

    pub fn draft_just_ended(&self) -> bool {
        self.draft_ended
    }

    /// Returns the line the last unshifted Enter submitted, if it is still reconstructable.
    pub fn take_submitted_line(&mut self) -> Option<String> {
        self.submitted.take()
    }

    /// Appends bytes to the tracked draft line; once it is edited mid-line or overflows,
    /// the buffer is dropped and never matched again.
    fn push_line(&mut self, bytes: &[u8]) {
        if self.line_dirty || self.line.len() + bytes.len() > LINE_MAX {
            self.line.clear();
            self.line_dirty = true;
            return;
        }
        self.line.extend_from_slice(bytes);
    }

    /// Submitting input also waits for the draft, bounded since the last human key.
    pub(super) fn wait(&self, quiet: Duration, submits: bool, draft: Duration) -> Duration {
        let Some(at) = self.last_human else { return Duration::ZERO };
        if submits && self.draft_ended {
            return PASTE_GAP.saturating_sub(at.elapsed());
        }
        let hold = if submits && self.draft > 0 { quiet.max(draft) } else { quiet };
        hold.saturating_sub(at.elapsed())
    }

    fn key(&mut self, code: u32, modifiers: u32) {
        self.draft_ended = false;
        let modifiers = modifiers.saturating_sub(1) & !0xc0;
        match (code, modifiers + 1) {
            (13, 1) => {
                self.draft = 0;
                self.draft_ended = true;
                if !self.line_dirty {
                    self.submitted = Some(String::from_utf8_lossy(&self.line).into_owned());
                }
                self.line.clear();
                self.line_dirty = false;
            }
            (3 | 21, 1) | (99 | 117, 5) => {
                self.draft = 0;
                self.draft_ended = true;
                self.line.clear();
                self.line_dirty = false;
            }
            (23, 1) | (119, 5) => {
                // Ctrl+W kills a word: the surviving line cannot be reconstructed.
                self.line.clear();
                self.line_dirty = true;
            }
            (8 | 127, 1) => {
                self.draft = self.draft.saturating_sub(1);
                while let Some(&b) = self.line.last() {
                    self.line.pop();
                    if b & 0xc0 != 0x80 {
                        break;
                    }
                }
            }
            (32..=0x10ffff, 1 | 2)
                if char::from_u32(code).is_some_and(|c| !c.is_control()) && !(57344..=63743).contains(&code) =>
            {
                self.draft = self.draft.saturating_add(1);
                if let Some(c) = char::from_u32(code) {
                    let mut buf = [0u8; 4];
                    self.push_line(c.encode_utf8(&mut buf).as_bytes());
                }
            }
            _ => {}
        }
    }

    /// Common CSI-u and Win32 press forms; other terminal sequences type no text.
    /// Returns whether the sequence was real input (a key press, a paste start)
    /// rather than passive terminal state (focus switches, mouse reports).
    fn escape(&mut self) -> bool {
        let seq = self.sequence.clone();
        if seq == b"\x1b[200~" {
            self.pasting = true;
            return true;
        } else if seq.starts_with(b"\x1b[") && seq.ends_with(b"_") {
            let Ok(body) = std::str::from_utf8(&seq[2..seq.len() - 1]) else { return false };
            // Omitted fields default to zero, the repeat count to one.
            let mut params = [0, 0, 0, 0, 0, 1];
            let mut fields = body.split(';');
            for (param, field) in params.iter_mut().zip(&mut fields) {
                if !field.is_empty() {
                    let Ok(value) = field.parse::<u32>() else { return false };
                    *param = value;
                }
            }
            if fields.next().is_some() {
                return false;
            }
            let [_, _, code, down, control, repeat] = &params;
            if *down == 0 || *repeat == 0 || (0xdc00..=0xdfff).contains(code) {
                return false;
            }
            // UnicodeChar can be a UTF-16 pair: count its leading event once.
            let code = if (0xd800..=0xdbff).contains(code) { 0xfffd } else { *code };
            // AltGr arrives as Ctrl+Alt with the character it typed.
            let altgr = control & 3 != 0 && control & 12 != 0 && code >= 32;
            let modifiers = if altgr {
                1
            } else {
                1 + u32::from(control & 16 != 0)
                    + 2 * u32::from(control & 3 != 0)
                    + 4 * u32::from(control & 12 != 0 && !matches!(code, 3 | 21))
            };
            let before = self.draft;
            self.key(code, modifiers);
            let repeats = (*repeat - 1) as usize;
            if self.draft > before {
                self.draft = self.draft.saturating_add(repeats);
            } else if self.draft < before && !self.draft_ended {
                self.draft = self.draft.saturating_sub(repeats);
            }
            return true;
        } else if seq.starts_with(b"\x1b[") && seq.ends_with(b"u") {
            let Ok(body) = std::str::from_utf8(&seq[2..seq.len() - 1]) else { return false };
            let mut params = body.split(';');
            let code = params.next().and_then(|p| p.split(':').next()?.parse::<u32>().ok());
            let mut mods = params.next().unwrap_or("").split(':');
            let modifiers = mods.next().filter(|s| !s.is_empty()).unwrap_or("1").parse::<u32>().ok();
            let event = mods.next().unwrap_or("1");
            // Releases do not type another character.
            if event == "3" {
                return false;
            }
            if let (Some(code), Some(modifiers)) = (code, modifiers) {
                self.key(code, modifiers);
                return true;
            }
            return false;
        }
        // Focus-in (`\x1b[I`), focus-out (`\x1b[O`) and mouse reports are passive
        // terminal state: they neither end a draft nor reset the quiet gate. Only
        // a mouse press (a click) may move the cursor and leave the line unmatchable.
        if passive_escape(&seq) {
            if mouse_press(&seq) && !self.line.is_empty() {
                self.line.clear();
                self.line_dirty = true;
            }
            return false;
        }
        // Navigation and other unmodeled sequences type no text, but a mid-line
        // cursor move makes the upcoming submitted command unmatchable.
        self.draft_ended = false;
        if !self.line.is_empty() {
            self.line.clear();
            self.line_dirty = true;
        }
        true
    }

    /// Tracks one viewer chunk of human bytes, reporting what they turned out
    /// to be: real input, passive terminal state, or a sequence still arriving.
    pub(super) fn track(&mut self, bytes: &[u8]) -> HumanInput {
        let mut result = HumanInput::Pending;
        for (index, &b) in bytes.iter().enumerate() {
            if self.pasting {
                if b == 0x1b || !self.sequence.is_empty() {
                    self.sequence.push(b);
                    if self.sequence == b"\x1b[201~" {
                        self.pasting = false;
                        self.sequence.clear();
                    } else if !b"\x1b[201~".starts_with(&self.sequence) {
                        let restart = b == 0x1b;
                        self.draft = self.draft.saturating_add(
                            self.sequence.iter().filter(|b| **b & 0xc0 != 0x80).count() - usize::from(restart),
                        );
                        self.sequence.clear();
                        if restart {
                            self.sequence.push(b);
                        }
                    }
                } else if b & 0xc0 != 0x80 {
                    self.draft = self.draft.saturating_add(1);
                    // A pasted newline is data for the input box, not a submit: such a
                    // paste can still carry text plus commands, so never match it.
                    if b == b'\n' || b == b'\r' {
                        self.line.clear();
                        self.line_dirty = true;
                    } else {
                        self.push_line(&[b]);
                    }
                } else {
                    self.push_line(&[b]);
                }
                self.draft_ended = false;
                result = HumanInput::Active;
            } else if self.sequence == b"\x1b" && (b == 0x1b || (index == 0 && (b < 0x20 || b == 0x7f))) {
                self.sequence.clear();
                if b == 0x1b {
                    self.sequence.push(b);
                    self.draft_ended = false;
                } else {
                    self.key(b.into(), 1);
                }
                result = HumanInput::Active;
            } else if b == 0x1b || !self.sequence.is_empty() {
                self.sequence.push(b);
                let seq = &self.sequence;
                let complete = match seq.as_slice() {
                    [0x1b] | [0x1b, b'[' | b'O'] => false,
                    [0x1b, b'[', b'M', ..] => seq.len() >= 6, // X10 mouse coordinates
                    [0x1b, b'[', ..] => (0x40..=0x7e).contains(&b),
                    _ => true,
                };
                if complete || self.sequence.len() >= 128 {
                    if self.escape() {
                        result = HumanInput::Active;
                    } else if result == HumanInput::Pending {
                        result = HumanInput::Passive;
                    }
                    self.sequence.clear();
                }
            } else if b < 0x80 {
                self.key(b.into(), 1);
                result = HumanInput::Active;
            } else {
                if b & 0xc0 != 0x80 {
                    self.draft_ended = false;
                    self.draft = self.draft.saturating_add(1);
                }
                self.push_line(&[b]);
                result = HumanInput::Active;
            }
        }
        result
    }

    /// A person pressed keys while an agent's input was going in.
    pub fn has_held(&self) -> bool {
        self.held_human
    }

    /// Starts or ends an agent's input; ending returns the viewer bytes held meanwhile.
    pub fn set_busy(&mut self, busy: bool) -> Vec<u8> {
        self.busy = busy;
        if busy {
            Vec::new()
        } else {
            self.held_human = false;
            std::mem::take(&mut self.held)
        }
    }

    /// Viewer bytes: straight through, or held while an agent types.
    /// Only real human input (typing, edits, pastes) resets the quiet period;
    /// passive focus switches and mouse reports neither do, nor interrupt a busy send.
    pub fn viewer(&mut self, bytes: &[u8], human: bool) -> Vec<u8> {
        let active = human && self.track(bytes) == HumanInput::Active;
        if active {
            self.last_human = Some(Instant::now());
        }
        if self.busy {
            self.held.extend_from_slice(bytes);
            self.held_human |= active;
            Vec::new()
        } else {
            bytes.to_vec()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_replies_preserve_the_human_quiet_gate() {
        let mut gate = Gate::default();
        assert_eq!(gate.viewer(b"reply", false), b"reply");
        assert!(gate.last_human.is_none());
        gate.viewer(b"x", true);
        let human = gate.last_human;
        gate.set_busy(true);
        assert!(gate.viewer(b"automatic", false).is_empty());
        assert!(!gate.has_held(), "automatic replies are not a person interrupting a scroll");
        assert_eq!(gate.last_human, human);
        gate.viewer(b"typed", true);
        assert!(gate.has_held());
        assert_eq!(gate.set_busy(false), b"automatictyped");
        assert!(!gate.has_held());
    }

    #[test]
    fn a_draft_lasts_until_sent_or_cleared_in_legacy_and_kitty_modes() {
        let draft = |chunks: &[&[u8]]| {
            let mut g = Gate::default();
            for chunk in chunks {
                g.viewer(chunk, true);
            }
            g.draft
        };
        assert_eq!(draft(&[b"hey", "é".as_bytes()]), 4);
        for clear in [b"\r".as_slice(), b"\x03", b"\x15", b"\x1b[13u", b"\x1b[99;5u", b"\x1b[117;5:1u"] {
            assert_eq!(draft(&[b"hey", clear]), 0, "{clear:?}");
        }
        assert_eq!(draft(&[b"hi\x7f\x08\x7f"]), 0);
        assert_eq!(draft(&[b"\x1b[97u\x1b[98;;98u\x1b[127u"]), 1);
        assert_eq!(draft(&[b"\x1b[97;1:1u\x1b[97;1:2u\x1b[97;1:3u"]), 2);
        assert_eq!(draft(&[b"\x1b[97;129u\x1b[97;129:2u\x7f"]), 1);
        assert_eq!(draft(&[b"hey\x1b[99;133u"]), 0);
        assert_eq!(draft(&[b"hey\x1b", b"\r"]), 0);
        assert_eq!(draft(&[b"hey\x1b\r"]), 3, "legacy shift+enter does not submit");
        assert_eq!(draft(&[b"\x1b", b"\x1b[200~a\r\x1b[201~"]), 2);
        assert_eq!(draft(&[b"hey\x1b[13;1:3u\x1b[99;5:3u"]), 3);
        assert_eq!(draft(&[b"\x1b[A\x1bOB\x1bb\x1b[120;3u\x1b[13;2u\x1b[I\x1b[<0;1;1M"]), 0);
        assert_eq!(draft(&[b"\x1b[M !!"]), 0, "legacy mouse report");
        assert_eq!(draft(&[b"\x1b[200~a\rb\x1b[201~"]), 3, "pasted Enter does not submit");
        assert_eq!(draft(&[b"\x1b[200~a\x1b\x1b[201~\r"]), 0, "pasted Esc before end");
        assert_eq!(draft(&[b"\x1b[20", b"0~ab\x1b[20", b"1~\x1b[13", b"u"]), 0, "fragmented sequences");
        let mut g = Gate::default();
        g.viewer(b"automatic", false);
        assert_eq!(g.draft, 0);
        g.viewer(b"x", true);
        g.viewer(b"\r", false);
        assert_eq!(g.draft, 1);
        assert!(!g.wait(Duration::ZERO, true, Duration::from_secs(60)).is_zero());
        g.viewer(b"\x1b[99;5u", true);
        assert!(!g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero());
        g.last_human = Some(Instant::now() - PASTE_GAP);
        assert!(g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero());
        assert!(
            !g.wait(Duration::from_secs(3), false, Duration::from_secs(60)).is_zero(),
            "keys keep their quiet wait"
        );
        g.viewer(b"\x1b[A", true);
        assert!(
            !g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero(),
            "other keys keep the quiet wait"
        );
        g.viewer(b"x", true);
        g.last_human = Some(Instant::now() - Duration::from_secs(61));
        assert!(
            g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero(),
            "a draft expires after the last key"
        );
    }

    #[test]
    fn handover_restores_partial_input_and_elapsed_quiet() {
        let mut g = Gate::default();
        g.viewer(b"\x1b[200~draft\x1b[20", true);
        g.last_human = Some(Instant::now() - Duration::from_secs(20));
        let saved = serde_json::to_vec(&g.snapshot().unwrap()).unwrap();
        let mut restored = Gate::restore(serde_json::from_slice(&saved).unwrap());
        let left = restored.wait(Duration::ZERO, true, Duration::from_secs(60));
        assert!(left > Duration::from_secs(39) && left <= Duration::from_secs(40));
        restored.viewer(b"1~\r", true);
        assert_eq!(restored.draft, 0);
        assert!(!restored.pasting);
        assert!(restored.draft_ended);
    }

    #[test]
    fn win32_key_events_track_text_repeats_and_clear_controls() {
        let mut g = Gate::default();
        for chunk in [b"\x1b[65;30;97;1;0;1_\x1b[0;0;".as_slice(), b"233;1;0;3_\x1b[65;30;97;0;0;1_"] {
            g.viewer(chunk, true);
        }
        assert_eq!(g.draft, 4);
        g.viewer(b"\x1b[0;0;55357;1;0;1_\x1b[0;0;56832;1;0;1_", true);
        assert_eq!(g.draft, 5, "a UTF-16 surrogate pair types one character");
        g.viewer(b"\x1b[8;14;8;1;0;3_", true);
        assert_eq!(g.draft, 2);
        for clear in [b"\x1b[13;28;13;1;0;1_".as_slice(), b"\x1b[67;46;3;1;8;1_", b"\x1b[85;22;21;1;4;1_"] {
            g.viewer(b"x", true);
            g.viewer(clear, true);
            assert_eq!(g.draft, 0);
            assert!(g.draft_ended);
        }
        g.viewer(b"\x1b[13;28;13;0;0;1_", true);
        assert!(g.draft_ended, "key-up preserves the submit");
        g.viewer(b"\x1b[81;16;64;1;9;1_x\x7f", true);
        assert_eq!(g.draft, 1, "AltGr types its character");
        g.viewer(b"\x1b[;;100;1_", true);
        assert_eq!(g.draft, 2, "omitted fields take their defaults");
        g.viewer(b"\x1b[;;13;1_", true);
        assert!(g.draft_ended);
    }

    #[test]
    fn gate_tracks_submitted_lines_and_refuses_edited_or_multiline_input() {
        let line = |chunks: &[&[u8]]| {
            let mut g = Gate::default();
            for chunk in chunks {
                g.viewer(chunk, true);
            }
            g.take_submitted_line()
        };
        // Plain typing (ASCII and UTF-8) submits the whole line.
        assert_eq!(line(&[b"/clear", b"\r"]).as_deref(), Some("/clear"));
        assert_eq!(line(&["héllo\r".as_bytes()]).as_deref(), Some("héllo"));
        // Backspace and Ctrl+U corrections stay reconstructable.
        assert_eq!(line(&[b"/clea\x7fr\r"]).as_deref(), Some("/cler"));
        assert_eq!(line(&[b"/clearx\x7f\r"]).as_deref(), Some("/clear"));
        // Ctrl+C / Ctrl+W clear or corrupt the line without submitting it.
        assert_eq!(line(&[b"junk\x03"]), None);
        assert_eq!(line(&[b"/clear\x17\r"]), None);
        // A single-line bracketed paste behaves like typing; a pasted newline cannot be matched.
        assert_eq!(line(&[b"\x1b[200~/clear\x1b[201~", b"\r"]).as_deref(), Some("/clear"));
        assert_eq!(line(&[b"\x1b[200~/clear\nmore\x1b[201~", b"\r"]), None);
        // CSI-u Enter submits; CSI-u shift+Enter (legacy Alt+Enter forms too) do not.
        assert_eq!(line(&[b"\x1b[13u"]).as_deref(), Some(""));
        assert_eq!(line(&[b"/clear", b"\x1b[13;2u"]), None);
        assert_eq!(line(&[b"/clear", b"\x1b\r"]), None, "legacy shift+enter does not submit");
        // Mid-line arrow navigation or mouse clicks make a non-empty draft untrackable,
        // while focus events and clicks/arrows BEFORE typing still allow matching `/clear`.
        assert_eq!(line(&[b"/clear\x1b[A\r"]), None);
        assert_eq!(line(&[b"/clear", b"\x1b[<0;1;1M", b"\r"]), None);
        assert_eq!(line(&[b"\x1b[I", b"\x1b[<0;10;5M\x1b[<0;10;5m", b"/clear\r"]).as_deref(), Some("/clear"));
        assert_eq!(line(&[b"\x1b[A", b"/clear\r"]).as_deref(), Some("/clear"));
        assert_eq!(line(&[b"/cle", b"\x1b[I", b"ar\r"]).as_deref(), Some("/clear"));
        // Win32 input mode: '/' key-down then Enter key-down.
        assert_eq!(line(&[b"\x1b[70;18;47;1;0;1_", b"\x1b[13;28;13;1;0;1_"]).as_deref(), Some("/"));
        // Oversized input is never a command.
        let big = vec![b'a'; LINE_MAX + 1];
        assert_eq!(line(&[big.as_slice(), b"\r"]), None);
        // Take is one-shot, and matches the classification used by `send`.
        let mut g = Gate::default();
        g.viewer(b"/clear\r", true);
        let once = g.take_submitted_line();
        assert_eq!(once.as_deref(), Some("/clear"));
        assert_eq!(g.take_submitted_line(), None);
        assert!(once.as_deref().is_some_and(is_pty_session_reset_cmd));
        assert!(!line(&[b"fix the bug\r"]).as_deref().is_some_and(is_pty_session_reset_cmd));
    }

    #[test]
    fn passive_focus_and_mouse_reports_never_touch_the_human_gate() {
        let mut g = Gate::default();
        for report in [
            b"\x1b[I".as_slice(),         // focus in (?1004h)
            b"\x1b[O".as_slice(),         // focus out
            b"\x1b[<35;10;5M".as_slice(), // SGR any-motion hover (?1003h/?1006h)
            b"\x1b[<0;10;5M".as_slice(),  // SGR click press
            b"\x1b[<0;10;5m".as_slice(),  // SGR release
            b"\x1b[<64;10;5M".as_slice(), // SGR wheel up
            b"\x1b[M !!".as_slice(),      // X10 press (?9h/?1000h)
            b"\x1b[32;10;5M".as_slice(),  // URxvt/1015 press
        ] {
            g.viewer(report, true);
            assert!(g.last_human.is_none(), "{report:?} is passive");
        }
        // Real typing still marks the person present.
        g.viewer(b"x", true);
        assert!(g.last_human.is_some());
    }

    #[test]
    fn split_passive_sequences_stay_passive_and_keep_the_draft_end() {
        let mut g = Gate::default();
        g.viewer(b"hi\r", true);
        assert!(g.draft_ended);
        let quiet = g.last_human;
        // A hover arriving in pieces is still passive, and never ends the draft.
        g.viewer(b"\x1b[<3", true);
        g.viewer(b"5;10;5M", true);
        assert!(g.draft_ended, "a split passive report must not clear the draft end");
        assert_eq!(g.last_human, quiet, "the split hover does not refresh the quiet clock");
        // Focus out split across calls, then wheel and motion, ditto.
        g.viewer(b"\x1b[", true);
        g.viewer(b"O", true);
        g.viewer(b"\x1b[<64;3;3M\x1b[<35;4;4m", true);
        assert!(g.draft_ended);
        assert_eq!(g.last_human, quiet);
        // An active key after all that still ends the draft and marks the person.
        g.viewer(b"x", true);
        assert!(g.last_human.is_some());
        assert!(!g.draft_ended);
    }

    #[test]
    fn clicks_dirty_only_the_line_while_hover_and_wheel_leave_it_trackable() {
        // A click on a tracked line keeps it unmatchable without touching gate state.
        let mut g = Gate::default();
        g.viewer(b"/cle", true);
        let quiet = g.last_human;
        g.viewer(b"\x1b[<0;1;1M", true);
        assert_eq!(g.last_human, quiet, "a click is still passive for the quiet gate");
        g.viewer(b"ar\r", true);
        assert_eq!(g.take_submitted_line(), None, "the click moved the cursor mid-line");
        // Hover and wheel never touch the tracked line.
        let mut g = Gate::default();
        g.viewer(b"/cle", true);
        g.viewer(b"\x1b[<35;1;1M\x1b[<64;1;1M\x1b[67;2;2M", true);
        g.viewer(b"ar\r", true);
        assert_eq!(
            g.take_submitted_line().as_deref(),
            Some("/clear"),
            "hover, wheel and URxvt motion leave the line trackable"
        );
    }

    #[test]
    fn busy_sends_hold_passive_bytes_without_reading_them_as_interrupts() {
        let mut g = Gate::default();
        g.set_busy(true);
        assert!(g.viewer(b"\x1b[I\x1b[O\x1b[<35;1;1M\x1b[<64;1;1m\x1b[M !", true).is_empty());
        assert!(!g.has_held(), "focus switches and mouse reports are not a person interrupting");
        assert!(g.last_human.is_none());
        g.viewer(b"stop", true);
        assert!(g.has_held());
        assert_eq!(g.set_busy(false), b"\x1b[I\x1b[O\x1b[<35;1;1M\x1b[<64;1;1m\x1b[M !stop");
        assert!(!g.has_held());
    }

    #[test]
    fn passive_reports_do_not_stall_the_quiet_wait() {
        let mut g = Gate::default();
        g.viewer(b"x", true);
        g.last_human = Some(Instant::now() - Duration::from_secs(10));
        // A hover/focus storm cannot revive the expired quiet clock.
        for _ in 0..20 {
            g.viewer(b"\x1b[<35;1;1M", true);
        }
        g.viewer(b"\x1b[I\x1b[O", true);
        assert!(g.wait(Duration::from_secs(3), false, Duration::from_secs(60)).is_zero());
        assert!(!g.has_held());
        // But a draft's own countdown also survives the storm untouched.
        g.viewer(b"\x1b[200~note\x1b[201~", true);
        g.last_human = Some(Instant::now() - Duration::from_secs(59));
        for _ in 0..3 {
            g.viewer(b"\x1b[O", true);
            g.viewer(b"\x1b[<64;1;1M", true);
        }
        assert!(
            !g.wait(Duration::ZERO, true, Duration::from_secs(60)).is_zero(),
            "the 60s draft window is not reset by focus-outs and wheel events"
        );
    }
}
