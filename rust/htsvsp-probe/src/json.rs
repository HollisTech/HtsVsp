//! A JSON writer small enough to audit.
//!
//! No `serde`: the transcript has to be byte-stable across runs and tool
//! versions, and the shape is fixed. Key order is insertion order, indentation
//! is two spaces per level, and every value is rendered by one of these methods.

pub fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Lowercase hex, no separators, empty string for an empty buffer.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// An ordered `{ "key": value, ... }` block.
pub struct Fields {
    indent: usize,
    lines: Vec<String>,
}

impl Fields {
    pub fn new(indent: usize) -> Self {
        Self {
            indent,
            lines: Vec::new(),
        }
    }

    fn push(&mut self, key: &str, rendered: String) {
        let pad = " ".repeat(self.indent);
        self.lines.push(format!("{pad}{}: {rendered}", quote(key)));
    }

    pub fn string(&mut self, key: &str, value: &str) -> &mut Self {
        self.push(key, quote(value));
        self
    }

    pub fn number(&mut self, key: &str, value: impl std::fmt::Display) -> &mut Self {
        self.push(key, value.to_string());
        self
    }

    pub fn hex(&mut self, key: &str, bytes: &[u8]) -> &mut Self {
        self.push(key, quote(&hex(bytes)));
        self
    }

    /// A value already rendered as JSON (object, array, or a literal like
    /// `pending`).
    pub fn raw(&mut self, key: &str, value: &str) -> &mut Self {
        self.push(key, value.to_string());
        self
    }

    pub fn render(&self) -> String {
        self.lines.join(",\n")
    }

    /// `{ ... }` with the braces at `indent - 2` and the block's own lines at
    /// `indent`.
    pub fn render_object(&self) -> String {
        let pad = " ".repeat(self.indent.saturating_sub(2));
        format!("{pad}{{\n{}\n{pad}}}", self.render())
    }
}
