//! 自绘单行文本输入框（文本模型 + 光标 + 选择）。
//!
//! 为什么不用原生 `EDIT` 子控件：窗口是分层窗口（`WS_EX_LAYERED` +
//! `UpdateLayeredWindow`），父窗口不再走 `WM_PAINT`，**子控件不会被绘制**，
//! 也拿不到键盘焦点（没有插入光标、敲不进字）。所以这里自己实现编辑模型，
//! 由上层把文本和光标画到画布上。

use crate::canvas::{Canvas, Color};
use crate::text::{FontSpec, TextRenderer};

/// 按键常量（与 Win32 虚拟键码一致）。
pub const VK_BACK: u32 = 0x08;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_HOME: u32 = 0x24;
pub const VK_END: u32 = 0x23;
pub const VK_RETURN: u32 = 0x0D;

/// 单行文本输入状态。
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    /// 输入的文本。
    text: String,
    /// 插入光标位置（按字符计）。
    caret: usize,
    /// 选择锚点（按字符计）；与 `caret` 相等表示没有选择。
    anchor: usize,
    /// 鼠标正在拖动选择。
    dragging: bool,
}

impl TextInput {
    /// 新建一个空输入框。
    pub fn new() -> Self {
        TextInput::default()
    }

    /// 当前文本。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 插入光标位置（按字符计）。
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// 清空。
    pub fn clear(&mut self) {
        self.text.clear();
        self.caret = 0;
        self.anchor = 0;
    }

    /// 插入一个字符（普通按键或输入法提交）。
    pub fn insert(&mut self, ch: char) {
        self.insert_str(&ch.to_string());
    }

    /// 插入一段文本（输入法一次提交多个字符）。
    pub fn insert_str(&mut self, text: &str) {
        self.delete_selection();
        let index = self.byte_index(self.caret);
        self.text.insert_str(index, text);
        self.caret += text.chars().count();
        self.anchor = self.caret;
    }

    /// 退格。
    pub fn backspace(&mut self) {
        if self.has_selection() {
            self.delete_selection();
            return;
        }
        if self.caret == 0 {
            return;
        }
        let start = self.byte_index(self.caret - 1);
        let end = self.byte_index(self.caret);
        self.text.replace_range(start..end, "");
        self.caret -= 1;
        self.anchor = self.caret;
    }

    /// 删除。
    pub fn delete(&mut self) {
        if self.has_selection() {
            self.delete_selection();
            return;
        }
        let count = self.text.chars().count();
        if self.caret >= count {
            return;
        }
        let start = self.byte_index(self.caret);
        let end = self.byte_index(self.caret + 1);
        self.text.replace_range(start..end, "");
        self.anchor = self.caret;
    }

    /// 移动光标（`shift` 为真时扩展选择）。
    pub fn move_caret(&mut self, offset: isize, shift: bool) {
        let count = self.text.chars().count() as isize;
        let target = (self.caret as isize + offset).clamp(0, count) as usize;
        if shift {
            if self.anchor == self.caret {
                self.anchor = target;
            }
        } else {
            self.anchor = target;
        }
        self.caret = target;
    }

    /// 光标移到开头。
    pub fn move_home(&mut self, shift: bool) {
        self.set_caret(0, shift);
    }

    /// 光标移到结尾。
    pub fn move_end(&mut self, shift: bool) {
        self.set_caret(self.text.chars().count(), shift);
    }

    /// 全选。
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.chars().count();
    }

    /// 当前是否有选区。
    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    /// 选区范围（字符索引，左闭右开）。
    pub fn selection(&self) -> Option<(usize, usize)> {
        if !self.has_selection() {
            return None;
        }
        Some(if self.anchor < self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        })
    }

    /// 处理按键；返回 true 表示已处理（回车不算在这里，由上层决定）。
    pub fn handle_key(&mut self, vk: u32, ctrl: bool, shift: bool) -> bool {
        match vk {
            VK_BACK => {
                self.backspace();
                true
            }
            VK_DELETE => {
                self.delete();
                true
            }
            VK_LEFT => {
                self.move_caret(-1, shift);
                true
            }
            VK_RIGHT => {
                self.move_caret(1, shift);
                true
            }
            VK_HOME => {
                self.move_home(shift);
                true
            }
            VK_END => {
                self.move_end(shift);
                true
            }
            _ if ctrl && vk == 0x41 => {
                // Ctrl+A 全选
                self.select_all();
                true
            }
            _ if ctrl && vk == 0x56 => {
                // Ctrl+V 粘贴
                if let Some(text) = crate::clipboard::text() {
                    self.insert_str(&text);
                }
                true
            }
            _ => false,
        }
    }

    /// 鼠标按下：把光标放到指定字符处，并开始拖动选择。
    pub fn press_at(&mut self, index: usize) {
        let count = self.text.chars().count();
        let index = index.min(count);
        self.caret = index;
        self.anchor = index;
        self.dragging = true;
    }

    /// 鼠标拖动：光标跟随鼠标，锚点留在按下处（这样才有选区）。
    pub fn drag_to(&mut self, index: usize) {
        if !self.dragging {
            return;
        }
        let count = self.text.chars().count();
        self.caret = index.min(count);
    }

    /// 鼠标抬起：结束拖动选择（保留选区）。
    pub fn release(&mut self) {
        self.dragging = false;
    }

    /// 是否正在拖动选择。
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// 根据横坐标（相对文本起点）求出对应的字符索引，用于鼠标定位。
    pub fn index_at_x(&mut self, renderer: &mut TextRenderer, spec: &FontSpec, x: i32) -> usize {
        let widths = self.char_widths(renderer, spec);
        self.index_at_x_with(&widths, x)
    }

    /// 用已缓存的字符宽度求横坐标对应的字符索引。
    pub fn index_at_x_with(&self, widths: &[i32], x: i32) -> usize {
        let mut cursor = 0i32;
        for (index, width) in widths.iter().enumerate() {
            if x < cursor + width / 2 {
                return index;
            }
            cursor += width;
        }
        widths.len()
    }

    /// 每个字符的像素宽度（供调用方缓存后做鼠标定位）。
    pub fn char_widths(&mut self, renderer: &mut TextRenderer, spec: &FontSpec) -> Vec<i32> {
        self.text
            .chars()
            .map(|ch| renderer.measure(&ch.to_string(), spec).0)
            .collect()
    }

    /// 光标处字符索引 -> 字节索引。
    fn byte_index(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map(|(index, _)| index)
            .unwrap_or(self.text.len())
    }

    fn set_caret(&mut self, position: usize, shift: bool) {
        if shift {
            if self.anchor == self.caret {
                self.anchor = position;
            }
        } else {
            self.anchor = position;
        }
        self.caret = position;
    }

    fn delete_selection(&mut self) {
        if let Some((start, end)) = self.selection() {
            let from = self.byte_index(start);
            let to = self.byte_index(end);
            self.text.replace_range(from..to, "");
            self.caret = start;
            self.anchor = start;
        }
    }

    /// 把文本和插入光标画到画布上。
    ///
    /// 返回光标所在的 x 坐标（相对 `x`）。文本过长时按光标位置横向滚动。
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        renderer: &mut TextRenderer,
        x: i32,
        y: i32,
        width: i32,
        spec: &FontSpec,
        color: Color,
        caret_color: Color,
        selection_color: Color,
        caret_visible: bool,
    ) -> i32 {
        let widths = self.char_widths(renderer, spec);
        let caret_width: i32 = widths.iter().take(self.caret).sum();

        // 横向滚动：保证光标可见。
        let mut scroll = 0i32;
        if caret_width > width {
            scroll = caret_width - width + 8;
        }

        let (_, line_height) = renderer.measure("Ag", spec);
        let line_height = line_height.max(12);

        // 选区高亮
        if let Some((start, end)) = self.selection() {
            let start_x: i32 = widths.iter().take(start).sum();
            let end_x: i32 = widths.iter().take(end).sum();
            canvas.fill_rect(
                x - scroll + start_x,
                y,
                (end_x - start_x).max(1),
                line_height,
                selection_color,
            );
        }

        renderer.draw(canvas, x - scroll, y, &self.text, spec, color);

        if caret_visible {
            canvas.fill_rect(
                x - scroll + caret_width,
                y,
                1,
                line_height,
                caret_color,
            );
        }

        caret_width - scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_and_deletes() {
        let mut input = TextInput::new();
        input.insert('a');
        input.insert('b');
        assert_eq!(input.text(), "ab");
        assert_eq!(input.caret(), 2);

        input.backspace();
        assert_eq!(input.text(), "a");

        input.move_home(false);
        input.insert('z');
        assert_eq!(input.text(), "za");
    }

    #[test]
    fn handles_multibyte() {
        let mut input = TextInput::new();
        input.insert('中');
        input.insert('文');
        assert_eq!(input.text(), "中文");
        assert_eq!(input.caret(), 2);

        input.backspace();
        assert_eq!(input.text(), "中");
    }

    #[test]
    fn selection_is_replaced_on_insert() {
        let mut input = TextInput::new();
        for ch in "hello".chars() {
            input.insert(ch);
        }
        input.select_all();
        assert!(input.has_selection());
        input.insert('x');
        assert_eq!(input.text(), "x");
    }

    #[test]
    fn arrow_keys_move_caret() {
        let mut input = TextInput::new();
        for ch in "abc".chars() {
            input.insert(ch);
        }
        input.move_caret(-1, false);
        assert_eq!(input.caret(), 2);
        input.move_home(false);
        assert_eq!(input.caret(), 0);
        input.move_end(false);
        assert_eq!(input.caret(), 3);
    }
}
