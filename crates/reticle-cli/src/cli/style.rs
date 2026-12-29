//! 统一终端风格引擎（光学仪器排版）。
//!
//! 铁律：`--json`、非 TTY 管道/重定向、或 `NO_COLOR` 非空时，**一个 ANSI 字节都不许输出**。
//! 只有交互 TTY（或 `RETICLE_FORCE_COLOR=1` 且未设 `NO_COLOR`）才上色。
//!
//! 调色板与 `docs/DESIGN.md` 同源：琥珀 `#D7A052`、翡翠 `#3E8E6A`、朱砂 `#C8543F`、柔灰 `#8E95A0`。

use std::io::IsTerminal;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Style {
    color: bool,
}

impl Style {
    pub(crate) fn new(color: bool) -> Self {
        Self { color }
    }

    /// 环境检测：NO_COLOR 优先；否则 TTY 或 RETICLE_FORCE_COLOR=1。
    pub(crate) fn detect() -> Self {
        let no_color = std::env::var_os("NO_COLOR")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let forced = std::env::var("RETICLE_FORCE_COLOR")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        // TERM=dumb（如 cmd 里某些老环境 / CI 里强制 TERM=dumb）不支持颜色序列
        let dumb = std::env::var("TERM")
            .map(|v| v.trim().eq_ignore_ascii_case("dumb"))
            .unwrap_or(false);
        let tty = std::io::stdout().is_terminal();
        Self::new(!no_color && !dumb && (forced || tty))
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub(crate) fn accent(&self, text: &str) -> String {
        self.paint("38;2;215;160;82", text)
    }

    pub(crate) fn ok(&self, text: &str) -> String {
        self.paint("38;2;62;142;106", text)
    }

    pub(crate) fn danger(&self, text: &str) -> String {
        self.paint("38;2;200;84;63", text)
    }

    pub(crate) fn muted(&self, text: &str) -> String {
        self.paint("38;2;142;149;160", text)
    }

    pub(crate) fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }

    /// 发丝分隔线（─ 重复 width 列，下限 1）。
    pub(crate) fn hr(&self, width: usize) -> String {
        self.muted(&"─".repeat(width.max(1)))
    }

    /// 显示宽度：先剥掉 ANSI 序列，再按 CJK=2 计列。
    pub(crate) fn width(text: &str) -> usize {
        strip_ansi(text).chars().map(char_width).sum()
    }

    /// 右侧补空格到 `width` 显示列。
    pub(crate) fn pad(&self, text: &str, width: usize) -> String {
        let w = Self::width(text);
        if w >= width {
            text.to_string()
        } else {
            format!("{text}{}", " ".repeat(width - w))
        }
    }

    /// 左侧补空格到 `width` 显示列（数字右对齐）。
    pub(crate) fn pad_left(&self, text: &str, width: usize) -> String {
        let w = Self::width(text);
        if w >= width {
            text.to_string()
        } else {
            format!("{}{text}", " ".repeat(width - w))
        }
    }

    /// 按显示列截断（超出用 `…`；先剥 ANSI，避免把转义序列算进宽度）。
    pub(crate) fn trunc(&self, text: &str, width: usize) -> String {
        let text = strip_ansi(text);
        if Self::width(&text) <= width {
            return text;
        }
        if width == 0 {
            return String::new();
        }
        let mut out = String::new();
        let mut used = 0;
        for ch in text.chars() {
            let cw = char_width(ch);
            if used + cw > width.saturating_sub(1) {
                break;
            }
            out.push(ch);
            used += cw;
        }
        out.push('…');
        out
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                // CSI: ESC [ params... final(0x40..=0x7E)
                chars.next();
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: ESC ] ... BEL 或 ESC \ 结束
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {
                // 其它两字符转义序列：ESC + 1 个字符
                chars.next();
            }
        }
    }
    out
}

fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c == 0 {
        return 0;
    }
    if (0x0300..=0x036F).contains(&c)
        || (0xFE00..=0xFE0F).contains(&c)
        || (0xFE20..=0xFE2F).contains(&c)
        || (0x1AB0..=0x1AFF).contains(&c)
        // 零宽字符（ZWSP/ZWNJ/ZWJ/LRM/RLM/WJ/BOM）：不占显示列
        || (0x200B..=0x200F).contains(&c)
        || (0x2060..=0x2064).contains(&c)
        || c == 0xFEFF
    {
        return 0;
    }
    if c == 0x2028 || c == 0x2029 {
        return 0;
    }
    let wide = matches!(c,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFD);
    if wide {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_when_color_off() {
        let s = Style::new(false);
        assert_eq!(s.accent("ok"), "ok");
        assert_eq!(s.ok("pass"), "pass");
        assert!(!s.hr(4).contains('\x1b'));
    }

    #[test]
    fn ansi_when_color_on() {
        let s = Style::new(true);
        assert!(s.accent("x").starts_with("\x1b[38;2;215;160;82m"));
        assert!(s.danger("x").ends_with("\x1b[0m"));
    }

    #[test]
    fn width_counts_cjk_as_two() {
        assert_eq!(Style::width("abc"), 3);
        assert_eq!(Style::width("体检"), 4);
        assert_eq!(Style::width("ok ✓"), 4);
    }

    #[test]
    fn ansi_not_counted_in_width() {
        let s = Style::new(true);
        assert_eq!(Style::width(&s.accent("op")), 2);
        assert_eq!(Style::width(&s.pad(&s.accent("op"), 4)), 4);
    }

    #[test]
    fn pad_and_trunc() {
        let s = Style::new(false);
        assert_eq!(s.pad("ab", 5), "ab   ");
        assert_eq!(s.pad_left("7", 3), "  7");
        assert_eq!(s.trunc("abcdef", 4), "abc…");
        assert_eq!(s.trunc("体检报告", 5), "体检…");
    }
}

#[cfg(test)]
mod style_extra_tests {
    use super::*;

    #[test]
    fn strips_osc_and_csi_and_zero_width() {
        let s = "\u{1b}]0;title\u{7}abc\u{1b}[31mred\u{1b}[0m\u{200b}";
        assert_eq!(Style::width(s), 6);
        assert_eq!(strip_ansi(s), "abcred\u{200b}");
        assert_eq!(Style::width("a\u{200b}b"), 2);
        assert_eq!(Style::width("🙂"), 2);
    }
}
