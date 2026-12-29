use crate::{
    autoscroll::AutoScroll,
    document::{Document, Kind},
    fold::Region,
    syntax::{self, State},
    theme::{self, Palette},
};
use eframe::egui::{
    self, Align, Align2, Button, Color32, Context, CursorIcon, Event, EventFilter, FontId, Galley,
    Id, ImeEvent, Key, KeyboardShortcut, Modifiers, PointerButton, Pos2, Rect, ScrollArea, Sense,
    Shape, Stroke, Ui, ViewportCommand,
    epaint::TextOptions,
    pos2,
    style::ScrollAnimation,
    text::{CCursor, LayoutJob, TextFormat},
    vec2,
};
use ropey::Rope;
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

/// Lines longer than this are laid out in horizontal windows around the viewport.
const LONG_LINE: usize = 4096;
const WINDOW: usize = 1024;
const WINDOW_SPAN: usize = 4096;
const MAX_UNDO: usize = 1000;
const FONT_SIZE: f32 = 14.0;
/// Longest selection or word that Ctrl+F copies into the search field.
const MAX_SEARCH_SEED: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    /// Skip matches that start or end inside a longer word, as VS Code's "Match Whole Word".
    pub whole_word: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: true,
            whole_word: false,
        }
    }
}

struct Edit {
    start: usize,
    removed: String,
    inserted: String,
}

struct Group {
    edits: Vec<Edit>,
    before: (usize, usize),
    after: (usize, usize),
    typing: bool,
}

struct Scroll {
    position: usize,
    center: bool,
}

/// Cached galleys point into egui's font atlas, which egui rebuilds on new text options
/// (dark and light themes differ), a new scale, or when it fills up.
#[derive(Clone, Copy, PartialEq)]
struct AtlasState {
    options: TextOptions,
    fill: f32,
    scale: f32,
}

impl AtlasState {
    /// The fill ratio only shrinks when the atlas is cleared.
    fn rebuilt(&self, now: &Self) -> bool {
        self.options != now.options || self.scale != now.scale || now.fill < self.fill
    }
}

pub enum EditorAction {
    CopyPath(usize, usize),
    Format,
    PastedDocument(String),
}

#[derive(Clone, Copy)]
enum MenuAction {
    Undo,
    Redo,
    Cut,
    Copy,
    CopyPath,
    Paste,
    Delete,
    SelectAll,
    Format,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
}

/// A run of consecutive lines hidden by folded regions.
#[derive(Clone, Copy)]
struct Hidden {
    first: usize,
    last: usize,
    /// Hidden lines in the runs before this one.
    before: usize,
}

impl Hidden {
    fn len(&self) -> usize {
        self.last - self.first + 1
    }
}

/// Screen measurements shared by the drawing and the mouse handling.
struct Geometry {
    origin: Pos2,
    left: f32,
    row_height: f32,
    char_width: f32,
    gutter: f32,
    text_left: f32,
    column: usize,
}

impl Geometry {
    /// The column of the gutter that holds the fold arrows.
    fn arrows(&self) -> Range<f32> {
        self.left + self.gutter - 2.0 * self.char_width..self.left + self.gutter
    }
}

/// A chevron pointing right for a folded line and down for an unfolded one.
fn arrow(center: Pos2, folded: bool, color: Color32) -> Shape {
    let (long, short) = (3.0, 1.8);
    let points = if folded {
        vec![
            pos2(center.x - short, center.y - long),
            pos2(center.x + short, center.y),
            pos2(center.x - short, center.y + long),
        ]
    } else {
        vec![
            pos2(center.x - long, center.y - short),
            pos2(center.x, center.y + short),
            pos2(center.x + long, center.y - short),
        ]
    };
    Shape::line(points, Stroke::new(1.5, color))
}

/// The marker drawn after the text of a folded line.
fn chip_rect(layout: &LineLayout, geometry: &Geometry, y: f32) -> Rect {
    let x = geometry.text_left
        + Editor::x_of(layout, layout.len, geometry.char_width)
        + geometry.char_width;
    Rect::from_min_size(
        pos2(x, y + 2.0),
        vec2(geometry.char_width * 3.5, geometry.row_height - 4.0),
    )
}

#[derive(Clone)]
struct LineLayout {
    start: usize,
    len: usize,
    window: usize,
    count: usize,
    galley: Arc<Galley>,
}

pub struct Editor {
    rope: Rope,
    cursor: usize,
    anchor: usize,
    column: Option<usize>,
    undo: Vec<Group>,
    redo: Vec<Group>,
    sealed: bool,
    version: u64,
    pub editable: bool,
    kind: Option<Kind>,
    /// XML lexer state at the start of each line; only a valid prefix is kept.
    states: Vec<State>,
    /// May overestimate after deletions; it only sizes the horizontal scroll range.
    max_columns: usize,
    scroll: Option<Scroll>,
    layouts: HashMap<(usize, usize), LineLayout>,
    query: String,
    search_options: SearchOptions,
    matches: Vec<Range<usize>>,
    matches_version: u64,
    page_rows: usize,
    /// Blocks that can be folded, sorted by their first line.
    folds: Vec<Region>,
    /// Folded blocks by first line; the lines between their first and last line are hidden.
    collapsed: BTreeMap<usize, usize>,
    hidden: Vec<Hidden>,
    hidden_lines: usize,
    /// The last press toggled a fold or stopped the autoscroll, so the rest of that gesture
    /// must not move the caret.
    press_blocked: bool,
    context_target: Option<(usize, usize)>,
    autoscroll: AutoScroll,
    palette: &'static Palette,
    atlas: Option<AtlasState>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            rope: Rope::new(),
            cursor: 0,
            anchor: 0,
            column: None,
            undo: vec![],
            redo: vec![],
            sealed: true,
            version: 0,
            editable: true,
            kind: None,
            states: vec![State::Text],
            max_columns: 0,
            scroll: None,
            layouts: HashMap::new(),
            query: String::new(),
            search_options: SearchOptions::default(),
            matches: vec![],
            matches_version: u64::MAX,
            page_rows: 20,
            folds: vec![],
            collapsed: BTreeMap::new(),
            hidden: vec![],
            hidden_lines: 0,
            press_blocked: false,
            context_target: None,
            autoscroll: AutoScroll::default(),
            palette: &theme::DARK,
            atlas: None,
        }
    }
}

fn class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else {
        2
    }
}

fn digits(value: usize) -> usize {
    value.max(1).ilog10() as usize + 1
}

/// Lowercases one char to one char so char offsets in folded text stay valid.
fn fold(ch: char) -> char {
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(folded), None) => folded,
        _ => ch,
    }
}

impl Editor {
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn source(&self) -> &Rope {
        &self.rope
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn selected_text(&self) -> String {
        self.slice(self.selection())
    }

    pub fn slice(&self, range: Range<usize>) -> String {
        self.rope.slice(range).to_string()
    }

    /// Zero-based line and column of the cursor.
    pub fn line_column(&self) -> (usize, usize) {
        let line = self.rope.char_to_line(self.cursor);
        (line, self.cursor - self.rope.line_to_char(line))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn set_kind(&mut self, kind: Kind) {
        if self.kind != Some(kind) {
            self.kind = Some(kind);
            self.states.truncate(1);
            self.layouts.clear();
        }
    }

    /// Replaces the whole text without recording undo history.
    pub fn set_text(&mut self, text: &str) {
        self.rope = Rope::from_str(text);
        self.undo.clear();
        self.redo.clear();
        self.cursor = 0;
        self.anchor = 0;
        self.column = None;
        self.sealed = true;
        self.folds.clear();
        self.collapsed.clear();
        self.rebuild_hidden();
        self.changed(0);
        self.max_columns = (0..self.rope.len_lines())
            .map(|line| self.line_len(line))
            .max()
            .unwrap_or(0);
        self.scroll = Some(Scroll {
            position: 0,
            center: false,
        });
    }

    pub fn select_range(&mut self, start: usize, end: usize) {
        let len = self.len_chars();
        self.anchor = start.min(len);
        self.cursor = end.min(len);
        self.column = None;
        self.sealed = true;
        self.unhide(self.anchor);
        self.unhide(self.cursor);
        self.scroll = Some(Scroll {
            position: self.anchor,
            center: true,
        });
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.len_chars();
        self.sealed = true;
    }

    #[cfg(test)]
    pub fn place_cursor(&mut self, position: usize) {
        self.move_to(position, false);
    }

    /// Replaces a range as one undoable action and places the cursor after it.
    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        let before = (self.anchor, self.cursor);
        let start = range.start.min(self.len_chars());
        let removed = self.apply(start, range.end, text);
        self.cursor = start + text.chars().count();
        self.anchor = self.cursor;
        self.column = None;
        self.sealed = true;
        self.push(Group {
            edits: vec![Edit {
                start,
                removed,
                inserted: text.into(),
            }],
            before,
            after: (self.anchor, self.cursor),
            typing: false,
        });
        self.reveal();
    }

    pub fn undo(&mut self) -> bool {
        let Some(group) = self.undo.pop() else {
            return false;
        };
        for edit in group.edits.iter().rev() {
            let end = edit.start + edit.inserted.chars().count();
            self.apply(edit.start, end, &edit.removed);
        }
        self.restore(group.before);
        self.redo.push(group);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(group) = self.redo.pop() else {
            return false;
        };
        for edit in &group.edits {
            let end = edit.start + edit.removed.chars().count();
            self.apply(edit.start, end, &edit.inserted);
        }
        self.restore(group.after);
        self.undo.push(group);
        true
    }

    pub fn set_search(&mut self, query: &str, options: SearchOptions) {
        if self.query != query || self.search_options != options {
            self.query = query.into();
            self.search_options = options;
            self.matches_version = u64::MAX;
        }
    }

    /// Text to search for: a single-line selection, or the word at the caret when nothing is
    /// selected.
    pub fn search_seed(&self) -> Option<String> {
        let selection = self.selection();
        if !selection.is_empty() {
            if selection.len() > MAX_SEARCH_SEED {
                return None;
            }
            let text = self.selected_text();
            return (!text.contains(['\n', '\r'])).then_some(text);
        }
        let is_word = |at: usize| at < self.len_chars() && class(self.rope.char(at)) == 1;
        let at = if is_word(self.cursor) {
            self.cursor
        } else if self.cursor > 0 && is_word(self.cursor - 1) {
            self.cursor - 1
        } else {
            return None;
        };
        let word = self.word_range(at);
        (word.len() <= MAX_SEARCH_SEED).then(|| self.slice(word))
    }

    /// Replaces the selection if it is a match, then selects the next match.
    pub fn replace_match(&mut self, replacement: &str) -> bool {
        self.ensure_matches();
        let selection = self.selection();
        let selected = self
            .matches
            .binary_search_by_key(&selection.start, |m| m.start)
            .is_ok_and(|index| self.matches[index].end == selection.end);
        if selected {
            self.replace(selection, replacement);
        }
        self.find(false);
        selected
    }

    /// Replaces every match as one undoable action and returns how many there were.
    pub fn replace_all(&mut self, replacement: &str) -> usize {
        self.ensure_matches();
        let Some(first) = self.matches.first().cloned() else {
            return 0;
        };
        // Matches may sit in folded lines and change the line structure; the worker finds the
        // blocks again once the edit is analysed.
        self.folds.clear();
        self.unfold_all();
        let before = (self.anchor, self.cursor);
        let matches = std::mem::take(&mut self.matches);
        // Back to front, so the stored start offsets stay valid for undo and redo.
        let edits = matches
            .iter()
            .rev()
            .map(|found| Edit {
                start: found.start,
                removed: self.apply(found.start, found.end, replacement),
                inserted: replacement.into(),
            })
            .collect();
        self.cursor = first.start;
        self.anchor = first.start;
        self.column = None;
        self.sealed = true;
        self.push(Group {
            edits,
            before,
            after: (self.anchor, self.cursor),
            typing: false,
        });
        self.reveal();
        matches.len()
    }

    pub fn match_count(&mut self) -> usize {
        self.ensure_matches();
        self.matches.len()
    }

    /// Selects the next or previous literal match, wrapping around.
    pub fn find(&mut self, backwards: bool) -> bool {
        self.ensure_matches();
        let selection = self.selection();
        let found = if backwards {
            let index = self.matches.partition_point(|m| m.start < selection.start);
            index
                .checked_sub(1)
                .and_then(|i| self.matches.get(i))
                .or(self.matches.last())
        } else {
            let index = self.matches.partition_point(|m| m.start < selection.end);
            self.matches.get(index).or(self.matches.first())
        };
        let Some(found) = found.cloned() else {
            return false;
        };
        self.select_range(found.start, found.end);
        true
    }

    fn ensure_matches(&mut self) {
        if self.matches_version == self.version {
            return;
        }
        self.matches_version = self.version;
        self.matches.clear();
        if self.query.is_empty() {
            return;
        }
        let mut text = self.rope.to_string();
        let mut query = self.query.clone();
        if !self.search_options.case_sensitive {
            text = text.chars().map(fold).collect();
            query = query.chars().map(fold).collect();
        }
        let length = query.chars().count();
        let is_word = |ch: Option<char>| ch.is_some_and(|ch| class(ch) == 1);
        // A boundary is broken only when word characters sit on both sides of it.
        let broken = |byte: usize| {
            is_word(text[..byte].chars().next_back()) && is_word(text[byte..].chars().next())
        };
        let (mut from, mut counted, mut chars) = (0, 0, 0);
        while let Some(found) = text[from..].find(query.as_str()) {
            let at = from + found;
            let end = at + query.len();
            if self.search_options.whole_word && (broken(at) || broken(end)) {
                // Retry one char later: a rejected match may overlap a valid one.
                from = at + text[at..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
            chars += text[counted..at].chars().count();
            counted = at;
            self.matches.push(chars..chars + length);
            from = end;
        }
    }

    fn restore(&mut self, (anchor, cursor): (usize, usize)) {
        let len = self.len_chars();
        self.anchor = anchor.min(len);
        self.cursor = cursor.min(len);
        self.column = None;
        self.sealed = true;
        self.reveal();
    }

    fn push(&mut self, group: Group) {
        self.undo.push(group);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Low-level mutation; returns the removed text.
    fn apply(&mut self, start: usize, end: usize, text: &str) -> String {
        let len = self.len_chars();
        let start = start.min(len);
        let end = end.clamp(start, len);
        let (first_line, last_line) = (self.rope.char_to_line(start), self.rope.char_to_line(end));
        let lines_before = self.rope.len_lines();
        let removed = self.rope.slice(start..end).to_string();
        self.rope.remove(start..end);
        self.rope.insert(start, text);
        self.changed(start);
        let delta = self.rope.len_lines() as isize - lines_before as isize;
        self.shift_folds(first_line, last_line, delta);
        let first = self.rope.char_to_line(start);
        let last = self.rope.char_to_line(start + text.chars().count());
        for line in first..=last {
            self.max_columns = self.max_columns.max(self.line_len(line));
        }
        removed
    }

    fn changed(&mut self, from: usize) {
        self.version += 1;
        self.context_target = None;
        let line = self.rope.char_to_line(from.min(self.len_chars()));
        self.states.truncate(line + 1);
        // Lines before the edit keep their text, offsets and lexer state.
        self.layouts.retain(|&(cached, _), _| cached < line);
    }

    fn type_text(&mut self, text: &str) {
        let range = self.selection();
        let before = (self.anchor, self.cursor);
        let multiline = text.contains(['\n', '\r']);
        let mergeable = !self.sealed
            && !multiline
            && range.is_empty()
            && self.undo.last().is_some_and(|group| {
                group.typing
                    && group.edits.len() == 1
                    && group.edits[0].start + group.edits[0].inserted.chars().count() == range.start
            });
        let removed = self.apply(range.start, range.end, text);
        self.cursor = range.start + text.chars().count();
        self.anchor = self.cursor;
        self.column = None;
        if mergeable {
            let group = self.undo.last_mut().expect("mergeable typing group");
            group.edits[0].inserted.push_str(text);
            group.after = (self.anchor, self.cursor);
        } else {
            self.push(Group {
                edits: vec![Edit {
                    start: range.start,
                    removed,
                    inserted: text.into(),
                }],
                before,
                after: (self.anchor, self.cursor),
                typing: !multiline,
            });
        }
        self.sealed = multiline;
        self.reveal();
    }

    fn reveal(&mut self) {
        self.unhide(self.cursor);
        self.scroll = Some(Scroll {
            position: self.cursor,
            center: false,
        });
    }

    /// Unfolds the blocks that hide the line of a position.
    fn unhide(&mut self, at: usize) {
        let line = self.rope.char_to_line(at.min(self.len_chars()));
        if self.hiding(line).is_some() {
            self.collapsed
                .retain(|&start, &mut end| !(start < line && line < end));
            self.rebuild_hidden();
        }
    }

    fn hiding(&self, line: usize) -> Option<Hidden> {
        let index = self.hidden.partition_point(|run| run.first <= line);
        index
            .checked_sub(1)
            .map(|index| self.hidden[index])
            .filter(|run| line <= run.last)
    }

    /// Lines that are not hidden by a fold; each one is drawn in its own row.
    fn rows(&self) -> usize {
        self.rope.len_lines() - self.hidden_lines
    }

    /// The row of a line; hidden lines share the row of the line that folds them.
    fn row_of(&self, line: usize) -> usize {
        let index = self.hidden.partition_point(|run| run.first <= line);
        match index.checked_sub(1).map(|index| self.hidden[index]) {
            None => line,
            Some(run) if line <= run.last => run.first - 1 - run.before,
            Some(run) => line - run.before - run.len(),
        }
    }

    fn line_of(&self, row: usize) -> usize {
        let index = self
            .hidden
            .partition_point(|run| run.first - run.before <= row);
        match index.checked_sub(1).map(|index| self.hidden[index]) {
            None => row,
            Some(run) => row + run.before + run.len(),
        }
    }

    fn rebuild_hidden(&mut self) {
        let lines = self.rope.len_lines();
        self.collapsed
            .retain(|&start, &mut end| start + 2 <= end && end < lines);
        let mut runs: Vec<(usize, usize)> = vec![];
        for (&start, &end) in &self.collapsed {
            let (first, last) = (start + 1, end - 1);
            match runs.last_mut() {
                Some(run) if first <= run.1 + 1 => run.1 = run.1.max(last),
                _ => runs.push((first, last)),
            }
        }
        let mut before = 0;
        self.hidden = runs
            .into_iter()
            .map(|(first, last)| {
                let run = Hidden {
                    first,
                    last,
                    before,
                };
                before += run.len();
                run
            })
            .collect();
        self.hidden_lines = before;
    }

    /// Keeps the blocks that an edit of lines `first..=last` left intact, moving them by the
    /// number of lines it added; the others are found again when the edit is analysed.
    fn shift_folds(&mut self, first: usize, last: usize, delta: isize) {
        if delta == 0 && first == last {
            return;
        }
        let shift = |region: Region| -> Option<Region> {
            if region.end < first {
                Some(region)
            } else if region.start > last {
                Some(Region {
                    start: region.start.checked_add_signed(delta)?,
                    end: region.end.checked_add_signed(delta)?,
                })
            } else if region.start < first && last < region.end {
                let end = region.end.checked_add_signed(delta)?;
                (end >= region.start + 2).then_some(Region { end, ..region })
            } else {
                None
            }
        };
        self.folds = std::mem::take(&mut self.folds)
            .into_iter()
            .filter_map(shift)
            .collect();
        self.collapsed = std::mem::take(&mut self.collapsed)
            .into_iter()
            .filter_map(|(start, end)| shift(Region { start, end }))
            .map(|region| (region.start, region.end))
            .collect();
        self.rebuild_hidden();
    }

    /// Installs the foldable blocks of the current text, keeping the folded ones that remain.
    pub fn set_folds(&mut self, folds: Vec<Region>) {
        let lines = self.rope.len_lines();
        self.folds = folds
            .into_iter()
            .filter(|region| region.end < lines)
            .collect();
        let folds = &self.folds;
        self.collapsed.retain(|&start, &mut end| {
            folds
                .binary_search_by_key(&start, |region| region.start)
                .is_ok_and(|index| folds[index].end == end)
        });
        self.rebuild_hidden();
    }

    fn fold_at(&self, line: usize) -> Option<Region> {
        self.folds
            .binary_search_by_key(&line, |region| region.start)
            .ok()
            .map(|index| self.folds[index])
    }

    /// The innermost unfolded block that contains the cursor line.
    fn foldable(&self) -> Option<Region> {
        let (line, _) = self.line_column();
        let upto = self.folds.partition_point(|region| region.start <= line);
        self.folds[..upto]
            .iter()
            .rev()
            .find(|region| line <= region.end && !self.collapsed.contains_key(&region.start))
            .copied()
    }

    /// The folded block that starts on the cursor line, or else the innermost one around it.
    fn unfoldable(&self) -> Option<usize> {
        let (line, _) = self.line_column();
        self.collapsed
            .range(..=line)
            .rev()
            .find(|&(_, &end)| line <= end)
            .map(|(&start, _)| start)
    }

    pub fn can_fold(&self) -> bool {
        self.foldable().is_some()
    }

    pub fn can_unfold(&self) -> bool {
        self.unfoldable().is_some()
    }

    pub fn can_fold_all(&self) -> bool {
        self.collapsed.len() < self.folds.len()
    }

    pub fn can_unfold_all(&self) -> bool {
        !self.collapsed.is_empty()
    }

    pub fn fold(&mut self) {
        if let Some(region) = self.foldable() {
            self.collapse(region);
        }
    }

    pub fn unfold(&mut self) {
        if let Some(start) = self.unfoldable() {
            self.collapsed.remove(&start);
            self.rebuild_hidden();
        }
    }

    pub fn fold_all(&mut self) {
        self.collapsed = self
            .folds
            .iter()
            .map(|region| (region.start, region.end))
            .collect();
        self.rebuild_hidden();
        self.surface();
    }

    pub fn unfold_all(&mut self) {
        self.collapsed.clear();
        self.rebuild_hidden();
    }

    fn collapse(&mut self, region: Region) {
        self.collapsed.insert(region.start, region.end);
        self.rebuild_hidden();
        self.surface();
    }

    /// Folds an unfolded block or unfolds a folded one; returns whether the line starts a block.
    fn toggle_fold(&mut self, line: usize) -> bool {
        if self.collapsed.remove(&line).is_some() {
            self.rebuild_hidden();
            return true;
        }
        let Some(region) = self.fold_at(line) else {
            return false;
        };
        self.collapse(region);
        true
    }

    /// Moves the caret and the selection start out of folded lines to the end of the fold line.
    fn surface(&mut self) {
        let visible = |editor: &Self, at: usize| {
            let line = editor.rope.char_to_line(at);
            match editor.hiding(line) {
                Some(run) => {
                    let header = run.first - 1;
                    editor.rope.line_to_char(header) + editor.line_len(header)
                }
                None => at,
            }
        };
        let (anchor, cursor) = (visible(self, self.anchor), visible(self, self.cursor));
        if (anchor, cursor) != (self.anchor, self.cursor) {
            self.anchor = anchor;
            self.cursor = cursor;
            self.column = None;
            self.scroll = Some(Scroll {
                position: cursor,
                center: false,
            });
        }
    }

    fn move_to(&mut self, position: usize, extend: bool) {
        self.cursor = position.min(self.len_chars());
        if !extend {
            self.anchor = self.cursor;
        }
        self.column = None;
        self.sealed = true;
        self.reveal();
    }

    fn line_len(&self, line: usize) -> usize {
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
        len
    }

    fn previous(&self, at: usize) -> usize {
        if at >= 2 && self.rope.char(at - 1) == '\n' && self.rope.char(at - 2) == '\r' {
            at - 2
        } else {
            at.saturating_sub(1)
        }
    }

    fn next(&self, at: usize) -> usize {
        let len = self.len_chars();
        if at + 1 < len && self.rope.char(at) == '\r' && self.rope.char(at + 1) == '\n' {
            at + 2
        } else {
            (at + 1).min(len)
        }
    }

    fn word_left(&self, mut at: usize) -> usize {
        while at > 0 && class(self.rope.char(at - 1)) == 0 {
            at -= 1;
        }
        if at > 0 {
            let kind = class(self.rope.char(at - 1));
            while at > 0 && class(self.rope.char(at - 1)) == kind {
                at -= 1;
            }
        }
        at
    }

    fn word_right(&self, mut at: usize) -> usize {
        let len = self.len_chars();
        while at < len && class(self.rope.char(at)) == 0 {
            at += 1;
        }
        if at < len {
            let kind = class(self.rope.char(at));
            while at < len && class(self.rope.char(at)) == kind {
                at += 1;
            }
        }
        at
    }

    fn word_range(&self, at: usize) -> Range<usize> {
        let len = self.len_chars();
        if len == 0 {
            return 0..0;
        }
        let at = at.min(len - 1);
        let kind = class(self.rope.char(at));
        let (mut start, mut end) = (at, at);
        while start > 0 && class(self.rope.char(start - 1)) == kind {
            start -= 1;
        }
        while end < len && class(self.rope.char(end)) == kind {
            end += 1;
        }
        start..end
    }

    fn vertical(&mut self, delta: isize, extend: bool) {
        let (line, column) = self.line_column();
        let column = self.column.unwrap_or(column);
        let last = self.rows().saturating_sub(1) as isize;
        let row = (self.row_of(line) as isize + delta).clamp(0, last) as usize;
        let target = self.line_of(row);
        let position = self.rope.line_to_char(target) + column.min(self.line_len(target));
        self.move_to(position, extend);
        self.column = Some(column);
    }

    fn delete(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.replace(range, "");
        }
    }

    fn handle_events(&mut self, ctx: &Context) -> Option<(u64, String)> {
        let events = ctx.input(|input| input.events.clone());
        let mut pasted_document = None;
        for event in events {
            match event {
                Event::Text(text) | Event::Ime(ImeEvent::Commit(text))
                    if self.editable && !text.is_empty() =>
                {
                    self.type_text(&text);
                }
                Event::Copy | Event::Cut => {
                    let selection = self.selection();
                    if !selection.is_empty() {
                        ctx.copy_text(self.selected_text());
                        if matches!(event, Event::Cut) && self.editable {
                            self.delete(selection);
                        }
                    }
                }
                Event::Paste(text) if self.editable => {
                    let selection = self.selection();
                    let whole_document = selection.len() == self.len_chars();
                    self.replace(selection, &text);
                    if whole_document && !text.is_empty() {
                        pasted_document = Some((self.version, text));
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => self.handle_key(key, modifiers),
                _ => {}
            }
        }
        pasted_document
    }

    fn handle_key(&mut self, key: Key, modifiers: Modifiers) {
        let extend = modifiers.shift;
        let word = modifiers.ctrl || modifiers.alt;
        let selection = self.selection();
        let (line, _) = self.line_column();
        let line_start = self.rope.line_to_char(line);
        match key {
            Key::ArrowLeft if !extend && !selection.is_empty() => {
                self.move_to(selection.start, false)
            }
            Key::ArrowRight if !extend && !selection.is_empty() => {
                self.move_to(selection.end, false)
            }
            Key::ArrowLeft => {
                let target = if word {
                    self.word_left(self.cursor)
                } else {
                    self.previous(self.cursor)
                };
                self.move_to(target, extend);
            }
            Key::ArrowRight => {
                let target = if word {
                    self.word_right(self.cursor)
                } else {
                    self.next(self.cursor)
                };
                self.move_to(target, extend);
            }
            Key::ArrowUp => self.vertical(-1, extend),
            Key::ArrowDown => self.vertical(1, extend),
            Key::PageUp => self.vertical(-(self.page_rows as isize), extend),
            Key::PageDown => self.vertical(self.page_rows as isize, extend),
            Key::Home if modifiers.command => self.move_to(0, extend),
            Key::End if modifiers.command => self.move_to(self.len_chars(), extend),
            Key::Home => self.move_to(line_start, extend),
            Key::End => self.move_to(line_start + self.line_len(line), extend),
            Key::Backspace if self.editable => {
                if selection.is_empty() {
                    let start = if word {
                        self.word_left(self.cursor)
                    } else {
                        self.previous(self.cursor)
                    };
                    self.delete(start..self.cursor);
                } else {
                    self.delete(selection);
                }
            }
            Key::Delete if self.editable => {
                if selection.is_empty() {
                    let end = if word {
                        self.word_right(self.cursor)
                    } else {
                        self.next(self.cursor)
                    };
                    self.delete(self.cursor..end);
                } else {
                    self.delete(selection);
                }
            }
            Key::Enter if self.editable => {
                let line_text = self.rope.line(line);
                let indent: String = line_text
                    .chars()
                    .take(self.cursor - line_start)
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                let crlf = line_text.len_chars() >= 2
                    && line_text.char(line_text.len_chars() - 2) == '\r'
                    && line_text.char(line_text.len_chars() - 1) == '\n';
                let newline = if crlf { "\r\n" } else { "\n" };
                self.replace(selection, &format!("{newline}{indent}"));
            }
            Key::Tab if self.editable && !modifiers.shift => self.type_text("  "),
            _ => {}
        }
    }

    fn state_at(&mut self, line: usize) -> State {
        while self.states.len() <= line {
            let previous = self.states.len() - 1;
            let start = self.rope.line_to_char(previous);
            let chars: Vec<char> = self
                .rope
                .slice(start..start + self.line_len(previous))
                .chars()
                .collect();
            let (_, next) = syntax::xml(&chars, self.states[previous]);
            self.states.push(next);
        }
        self.states[line]
    }

    fn window_for(&self, line: usize, column: usize) -> usize {
        if self.line_len(line) > LONG_LINE {
            column.saturating_sub(WINDOW / 2) / WINDOW * WINDOW
        } else {
            0
        }
    }

    fn line_layout(
        &mut self,
        ctx: &Context,
        line: usize,
        column: usize,
        font: &FontId,
    ) -> LineLayout {
        if self.layouts.len() > 1024 {
            self.layouts.clear();
        }
        let window = self.window_for(line, column);
        if let Some(layout) = self.layouts.get(&(line, window)) {
            return layout.clone();
        }
        let len = self.line_len(line);
        let start = self.rope.line_to_char(line);
        let end = if len > LONG_LINE {
            (window + WINDOW_SPAN).min(len)
        } else {
            len
        };
        // Tokens may begin before the window, so lex from the line start.
        let chars: Vec<char> = self.rope.slice(start..start + end).chars().collect();
        let spans = match self.kind {
            Some(Kind::Xml) => {
                let state = self.state_at(line);
                syntax::xml(&chars, state).0
            }
            Some(Kind::Json) => syntax::json(&chars),
            None => vec![],
        };
        let palette = self.palette;
        let mut job = LayoutJob::default();
        let mut append = |from: usize, to: usize, color: Color32| {
            if from < to {
                let text: String = chars[from..to].iter().collect();
                job.append(&text, 0.0, TextFormat::simple(font.clone(), color));
            }
        };
        let mut at = window;
        for span in spans {
            if span.range.end <= at {
                continue;
            }
            if span.range.start >= end {
                break;
            }
            let from = span.range.start.max(at);
            let to = span.range.end.min(end);
            append(at, from, palette.text);
            append(from, to, palette.syntax(span.style));
            at = to;
        }
        append(at, end, palette.text);
        let galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));
        let layout = LineLayout {
            start,
            len,
            window,
            count: end.saturating_sub(window),
            galley,
        };
        self.layouts.insert((line, window), layout.clone());
        layout
    }

    fn x_of(layout: &LineLayout, column: usize, char_width: f32) -> f32 {
        let base = layout.window as f32 * char_width;
        if column < layout.window {
            column as f32 * char_width
        } else if column - layout.window <= layout.count {
            base + layout
                .galley
                .pos_from_cursor(CCursor::new(column - layout.window))
                .min
                .x
        } else {
            base + layout.galley.size().x
                + (column - layout.window - layout.count) as f32 * char_width
        }
    }

    fn column_at(layout: &LineLayout, x: f32, char_width: f32, row_height: f32) -> usize {
        let base = layout.window as f32 * char_width;
        let width = layout.galley.size().x;
        let column = if x < base {
            (x / char_width).round().max(0.0) as usize
        } else if x > base + width {
            layout.window + layout.count + ((x - base - width) / char_width).round() as usize
        } else {
            layout.window
                + layout
                    .galley
                    .cursor_from_pos(vec2(x - base, row_height * 0.5))
                    .index
                    .0
        };
        column.min(layout.len)
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        id: Id,
        request_focus: bool,
        palette: &'static Palette,
        document: Option<&Document>,
    ) -> Option<EditorAction> {
        let ctx = ui.ctx().clone();
        let atlas = Self::atlas_state(&ctx);
        if !std::ptr::eq(self.palette, palette)
            || self.atlas.is_some_and(|seen| seen.rebuilt(&atlas))
        {
            self.palette = palette;
            self.layouts.clear();
        }
        let font = FontId::monospace(FONT_SIZE);
        let (row_height, char_width) =
            ctx.fonts_mut(|fonts| (fonts.row_height(&font), fonts.glyph_width(&font, 'M')));
        if request_focus {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
        let focused = ctx.memory(|memory| memory.has_focus(id));
        let mut pasted_document = None;
        if focused {
            ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: false,
                    },
                )
            });
            pasted_document = self.handle_events(&ctx);
        }
        self.ensure_matches();
        let lines = self.rope.len_lines();
        let rows = self.rows();
        let gutter = (digits(lines).max(3) as f32 + 3.0) * char_width;
        let padding = char_width * 0.5;
        let size = vec2(
            gutter + padding + (self.max_columns + 2) as f32 * char_width,
            rows as f32 * row_height,
        );
        ui.painter()
            .rect_filled(ui.available_rect_before_wrap(), 0.0, palette.background);
        let area = ui.available_rect_before_wrap();
        let scrolling = self.autoscroll.update(
            &ctx,
            ui.layer_id(),
            area,
            [size.x > area.width(), size.y > area.height()],
        );
        let menu = ScrollArea::both()
            .id_salt(id)
            .auto_shrink(false)
            .content_margin(egui::Margin::ZERO)
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().min;
                let content = Rect::from_min_size(origin, size.max(viewport.size()));
                ui.allocate_rect(content, Sense::hover());
                // Interacting with the stable id keeps keyboard focus across frames.
                let response = ui.interact(content, id, Sense::click_and_drag());
                let clip = ui.clip_rect();
                let text_left = origin.x + gutter + padding;
                self.page_rows = ((viewport.height() / row_height) as usize).max(1);
                let column = ((viewport.min.x - gutter - padding) / char_width).max(0.0) as usize;
                let geometry = Geometry {
                    origin,
                    left: clip.min.x,
                    row_height,
                    char_width,
                    gutter,
                    text_left,
                    column,
                };
                if scrolling.offset != vec2(0.0, 0.0) {
                    ui.scroll_with_delta_animation(-scrolling.offset, ScrollAnimation::none());
                }

                let hover = ctx.input(|input| input.pointer.hover_pos());
                if response.hovered() && !self.autoscroll.active() {
                    let on_control = hover.is_some_and(|pos| {
                        self.fold_control_at(&ctx, &font, &geometry, pos).is_some()
                    });
                    ctx.set_cursor_icon(if on_control {
                        CursorIcon::PointingHand
                    } else {
                        CursorIcon::Text
                    });
                }
                let pointer = ctx.input(|input| input.pointer.interact_pos());
                if let Some(pos) = pointer {
                    let swallowed = scrolling.swallowed_click;
                    let pressed = !swallowed && ctx.input(|input| input.pointer.primary_pressed());
                    let secondary = !swallowed
                        && response.hovered()
                        && ctx.input(|input| input.pointer.secondary_pressed());
                    if swallowed {
                        self.press_blocked = true;
                    } else if pressed {
                        self.press_blocked = false;
                    }
                    let blocked = self.press_blocked;
                    let (double, triple) = (
                        !blocked && response.double_clicked(),
                        !blocked && response.triple_clicked(),
                    );
                    let dragged = !blocked && response.dragged_by(PointerButton::Primary);
                    let fold_line = (pressed && response.hovered())
                        .then(|| self.fold_control_at(&ctx, &font, &geometry, pos))
                        .flatten();
                    if let Some(line) = fold_line {
                        self.toggle_fold(line);
                        self.press_blocked = true;
                        ctx.memory_mut(|memory| memory.request_focus(id));
                        ctx.request_repaint();
                    } else if (pressed && response.hovered())
                        || secondary
                        || dragged
                        || double
                        || triple
                    {
                        let row = (((pos.y - origin.y) / row_height).floor().max(0.0) as usize)
                            .min(rows - 1);
                        let line = self.line_of(row);
                        let layout = self.line_layout(&ctx, line, column, &font);
                        let hit = layout.start
                            + Self::column_at(&layout, pos.x - text_left, char_width, row_height);
                        if triple {
                            self.anchor = layout.start;
                            self.cursor = layout.start + self.rope.line(line).len_chars();
                        } else if double {
                            let word = self.word_range(hit);
                            self.anchor = word.start;
                            self.cursor = word.end;
                        } else if pressed {
                            ctx.memory_mut(|memory| memory.request_focus(id));
                            let shift = ctx.input(|input| input.modifiers.shift);
                            self.cursor = hit;
                            if !shift {
                                self.anchor = hit;
                            }
                        } else if secondary {
                            ctx.memory_mut(|memory| memory.request_focus(id));
                            // The nearest caret can be past the last digit of a value.
                            let column = hit - layout.start;
                            let glyph = if column > 0
                                && pos.x - text_left < Self::x_of(&layout, column, char_width)
                            {
                                hit - 1
                            } else {
                                hit
                            };
                            self.context_target = document
                                .and_then(|doc| doc.at_cursor(glyph as i32))
                                .map(|node| (node, glyph));
                            // Like native editors, right-clicking inside the selection keeps it.
                            let selection = self.selection();
                            if !(selection.start..=selection.end).contains(&hit) {
                                self.anchor = hit;
                                self.cursor = hit;
                            }
                        } else {
                            self.cursor = hit;
                            self.reveal();
                        }
                        self.column = None;
                        self.sealed = true;
                    }
                }

                if let Some(scroll) = self.scroll.take() {
                    let position = scroll.position.min(self.len_chars());
                    let line = self.rope.char_to_line(position);
                    let offset = position - self.rope.line_to_char(line);
                    let layout = self.line_layout(&ctx, line, offset, &font);
                    let x = text_left + Self::x_of(&layout, offset, char_width);
                    let y = origin.y + self.row_of(line) as f32 * row_height;
                    let target = Rect::from_min_max(
                        pos2(x - gutter - padding - char_width * 2.0, y),
                        pos2(x + char_width * 2.0, y + row_height),
                    );
                    ui.scroll_to_rect(target, scroll.center.then_some(Align::Center));
                    ctx.request_repaint();
                }

                // Folding or unfolding may have changed the rows after the content was sized.
                let rows = self.rows();
                let first = ((viewport.min.y / row_height).floor().max(0.0) as usize)
                    .min(rows.saturating_sub(1));
                let last = ((viewport.max.y / row_height).ceil().max(0.0) as usize).min(rows);
                let mut text_clip = clip;
                text_clip.min.x = clip.min.x + gutter;
                let painter = ui.painter().with_clip_rect(text_clip);
                let selection = self.selection();
                let (cursor_line, cursor_column) = self.line_column();
                let span_rect =
                    |layout: &LineLayout, y: f32, from: usize, to: usize, newline: bool| {
                        let x0 = text_left + Self::x_of(layout, from, char_width);
                        let mut x1 = text_left + Self::x_of(layout, to, char_width);
                        if newline {
                            x1 += char_width * 0.5;
                        }
                        Rect::from_min_max(pos2(x0, y), pos2(x1, y + row_height))
                    };
                for row in first..last {
                    let line = self.line_of(row);
                    let layout = self.line_layout(&ctx, line, column, &font);
                    let y = origin.y + row as f32 * row_height;
                    let (start, end) = (layout.start, layout.start + layout.len);
                    if line == cursor_line {
                        painter.rect_filled(
                            Rect::from_min_max(
                                pos2(clip.min.x, y),
                                pos2(clip.max.x, y + row_height),
                            ),
                            0.0,
                            palette.current_line,
                        );
                    }
                    let first_match = self.matches.partition_point(|m| m.end <= start);
                    for found in self.matches[first_match..]
                        .iter()
                        .take_while(|m| m.start <= end)
                    {
                        let rect = span_rect(
                            &layout,
                            y,
                            found.start.max(start) - start,
                            found.end.min(end) - start,
                            false,
                        );
                        painter.rect_filled(rect, 2.0, palette.search_match);
                    }
                    if !selection.is_empty() && selection.start <= end && selection.end > start {
                        let rect = span_rect(
                            &layout,
                            y,
                            selection.start.max(start) - start,
                            selection.end.min(end) - start,
                            selection.end > end,
                        );
                        painter.rect_filled(rect, 0.0, palette.selection);
                    }
                    let chip = self
                        .collapsed
                        .contains_key(&line)
                        .then(|| chip_rect(&layout, &geometry, y));
                    painter.galley(
                        pos2(text_left + layout.window as f32 * char_width, y),
                        layout.galley,
                        palette.text,
                    );
                    if let Some(chip) = chip {
                        painter.rect_filled(chip, 3.0, palette.selection);
                        for dot in 1..=3 {
                            let x = chip.min.x + chip.width() * dot as f32 / 4.0;
                            painter.circle_filled(pos2(x, chip.center().y), 1.5, palette.text);
                        }
                    }
                }

                if focused && self.hiding(cursor_line).is_none() {
                    let caret_layout = self.line_layout(&ctx, cursor_line, cursor_column, &font);
                    let caret_x = text_left + Self::x_of(&caret_layout, cursor_column, char_width);
                    let caret_y = origin.y + self.row_of(cursor_line) as f32 * row_height;
                    let caret = Rect::from_min_max(
                        pos2(caret_x, caret_y),
                        pos2(caret_x + 2.0, caret_y + row_height),
                    );
                    painter.rect_filled(caret, 0.0, palette.caret);
                    let to_global = ctx
                        .layer_transform_to_global(ui.layer_id())
                        .unwrap_or_default();
                    ctx.output_mut(|output| {
                        output.ime = Some(egui::output::IMEOutput {
                            purpose: egui::IMEPurpose::Normal,
                            rect: to_global * clip,
                            cursor_rect: to_global * caret,
                            should_interrupt_composition: false,
                        });
                    });
                }

                let gutter_rect =
                    Rect::from_min_max(clip.min, pos2(clip.min.x + gutter, clip.max.y));
                ui.painter()
                    .rect_filled(gutter_rect, 0.0, palette.background);
                let in_gutter =
                    response.hovered() && hover.is_some_and(|pos| gutter_rect.contains(pos));
                let arrows = geometry.arrows();
                for row in first..last {
                    let line = self.line_of(row);
                    let middle = origin.y + row as f32 * row_height + row_height * 0.5;
                    let number_color = if line == cursor_line {
                        palette.current_line_number
                    } else {
                        palette.line_number
                    };
                    ui.painter().text(
                        pos2(arrows.start, middle),
                        Align2::RIGHT_CENTER,
                        line + 1,
                        font.clone(),
                        number_color,
                    );
                    let folded = self.collapsed.contains_key(&line);
                    if folded || (in_gutter && self.fold_at(line).is_some()) {
                        let center = pos2((arrows.start + arrows.end) * 0.5, middle);
                        ui.painter()
                            .add(arrow(center, folded, palette.current_line_number));
                    }
                }

                if document.is_none() {
                    self.context_target = None;
                }
                self.context_menu(&response, id)
            });
        self.atlas = Some(Self::atlas_state(&ctx));
        menu.inner.or_else(|| {
            let (version, text) = pasted_document?;
            // Another edit in the same frame may already have changed the pasted text.
            (version == self.version).then_some(EditorAction::PastedDocument(text))
        })
    }

    /// Whether a point is on the fold arrow of its line or on the marker of a folded line;
    /// returns that line.
    fn fold_control_at(
        &mut self,
        ctx: &Context,
        font: &FontId,
        geometry: &Geometry,
        pos: Pos2,
    ) -> Option<usize> {
        let row = (pos.y - geometry.origin.y) / geometry.row_height;
        if row < 0.0 || row as usize >= self.rows() {
            return None;
        }
        let row = row as usize;
        let line = self.line_of(row);
        if geometry.arrows().contains(&pos.x) {
            return self.fold_at(line).map(|_| line);
        }
        if pos.x < geometry.left + geometry.gutter || !self.collapsed.contains_key(&line) {
            return None;
        }
        let layout = self.line_layout(ctx, line, geometry.column, font);
        let y = geometry.origin.y + row as f32 * geometry.row_height;
        chip_rect(&layout, geometry, y)
            .contains(pos)
            .then_some(line)
    }

    fn atlas_state(ctx: &Context) -> AtlasState {
        let (options, fill) =
            ctx.fonts_mut(|fonts| (*fonts.options(), fonts.font_atlas_fill_ratio()));
        AtlasState {
            options,
            fill,
            scale: ctx.pixels_per_point(),
        }
    }

    fn context_menu(&mut self, response: &egui::Response, id: Id) -> Option<EditorAction> {
        let ctx = response.ctx.clone();
        let selection = self.selection();
        let selected = !selection.is_empty();
        let editable = self.editable;
        let (can_undo, can_redo) = (self.can_undo(), self.can_redo());
        let (can_fold, can_unfold) = (self.can_fold(), self.can_unfold());
        let (can_fold_all, can_unfold_all) = (self.can_fold_all(), self.can_unfold_all());
        let mut chosen = None;
        response.context_menu(|ui| {
            let mut item = |ui: &mut Ui,
                            label: &str,
                            shortcut: Option<(Modifiers, Key)>,
                            enabled: bool,
                            action: MenuAction| {
                let mut button = Button::new(label);
                if let Some((modifiers, key)) = shortcut {
                    button = button
                        .shortcut_text(ctx.format_shortcut(&KeyboardShortcut::new(modifiers, key)));
                }
                if ui.add_enabled(enabled, button).clicked() {
                    chosen = Some(action);
                    ui.close();
                }
            };
            let command = Modifiers::COMMAND;
            item(
                ui,
                "Undo",
                Some((command, Key::Z)),
                editable && can_undo,
                MenuAction::Undo,
            );
            item(
                ui,
                "Redo",
                Some((command, Key::Y)),
                editable && can_redo,
                MenuAction::Redo,
            );
            ui.separator();
            item(
                ui,
                "Cut",
                Some((command, Key::X)),
                editable && selected,
                MenuAction::Cut,
            );
            item(
                ui,
                "Copy",
                Some((command, Key::C)),
                selected,
                MenuAction::Copy,
            );
            item(
                ui,
                "Copy Path",
                None,
                self.context_target.is_some(),
                MenuAction::CopyPath,
            );
            item(
                ui,
                "Paste",
                Some((command, Key::V)),
                editable,
                MenuAction::Paste,
            );
            item(
                ui,
                "Delete",
                Some((Modifiers::NONE, Key::Delete)),
                editable && selected,
                MenuAction::Delete,
            );
            ui.separator();
            item(
                ui,
                "Select all",
                Some((command, Key::A)),
                self.len_chars() > 0,
                MenuAction::SelectAll,
            );
            item(
                ui,
                "Format document",
                Some((command, Key::I)),
                editable && self.len_chars() > 0,
                MenuAction::Format,
            );
            ui.separator();
            let command_shift = command | Modifiers::SHIFT;
            item(
                ui,
                "Fold",
                Some((command_shift, Key::OpenBracket)),
                can_fold,
                MenuAction::Fold,
            );
            item(
                ui,
                "Unfold",
                Some((command_shift, Key::CloseBracket)),
                can_unfold,
                MenuAction::Unfold,
            );
            item(ui, "Fold all", None, can_fold_all, MenuAction::FoldAll);
            item(
                ui,
                "Unfold all",
                None,
                can_unfold_all,
                MenuAction::UnfoldAll,
            );
        });
        let action = chosen?;
        // Clicking the menu surrendered focus; the editor needs it back to receive the paste.
        ctx.memory_mut(|memory| memory.request_focus(id));
        match action {
            MenuAction::Undo => {
                self.undo();
            }
            MenuAction::Redo => {
                self.redo();
            }
            MenuAction::Cut => {
                ctx.copy_text(self.selected_text());
                self.delete(selection);
            }
            MenuAction::Copy => ctx.copy_text(self.selected_text()),
            MenuAction::CopyPath => {
                return self
                    .context_target
                    .map(|(node, hit)| EditorAction::CopyPath(node, hit));
            }
            MenuAction::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            MenuAction::Delete => self.delete(selection),
            MenuAction::SelectAll => self.select_all(),
            MenuAction::Format => return Some(EditorAction::Format),
            MenuAction::Fold => self.fold(),
            MenuAction::Unfold => self.unfold(),
            MenuAction::FoldAll => self.fold_all(),
            MenuAction::UnfoldAll => self.unfold_all(),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.set_text(text);
        editor
    }

    const MATCH_CASE: SearchOptions = SearchOptions {
        case_sensitive: true,
        whole_word: false,
    };
    const IGNORE_CASE: SearchOptions = SearchOptions {
        case_sensitive: false,
        whole_word: false,
    };

    #[test]
    fn typing_is_coalesced_and_undo_redo_restore_text() {
        let mut editor = editor("ab");
        editor.place_cursor(2);
        for ch in ["c", "d", "e"] {
            editor.type_text(ch);
        }
        assert_eq!(editor.text(), "abcde");
        assert!(editor.undo());
        assert_eq!(editor.text(), "ab");
        assert!(!editor.can_undo());
        assert!(editor.redo());
        assert_eq!(editor.text(), "abcde");
        assert_eq!(editor.cursor(), 5);
        editor.replace(0..2, "é😀");
        assert_eq!(editor.text(), "é😀cde");
        assert!(editor.undo());
        assert_eq!(editor.text(), "abcde");
    }

    #[test]
    fn crlf_is_one_cursor_step_and_enter_keeps_indentation() {
        let mut editor = editor("  a\r\nb");
        editor.place_cursor(3);
        assert_eq!(editor.next(3), 5);
        assert_eq!(editor.previous(5), 3);
        assert_eq!(editor.line_len(0), 3);
        editor.handle_key(Key::Enter, Modifiers::NONE);
        assert_eq!(editor.text(), "  a\r\n  \r\nb");
        editor.handle_key(Key::Backspace, Modifiers::NONE);
        assert_eq!(editor.text(), "  a\r\n \r\nb");
        editor.handle_key(Key::Backspace, Modifiers::CTRL);
        assert_eq!(editor.text(), "  \r\nb");
    }

    #[test]
    fn search_counts_unicode_matches_and_wraps() {
        let mut editor = editor("é x é x");
        editor.set_search("x", MATCH_CASE);
        assert_eq!(editor.match_count(), 2);
        assert!(editor.find(false));
        assert_eq!(editor.selection(), 2..3);
        assert!(editor.find(false));
        assert_eq!(editor.selection(), 6..7);
        assert!(editor.find(false));
        assert_eq!(editor.selection(), 2..3);
        assert!(editor.find(true));
        assert_eq!(editor.selection(), 6..7);
        editor.replace(0..0, "x");
        assert_eq!(editor.match_count(), 3);
    }

    #[test]
    fn case_insensitive_search_keeps_char_offsets() {
        let mut editor = editor("Éa éA éa");
        editor.set_search("éa", MATCH_CASE);
        assert_eq!(editor.match_count(), 1);
        editor.set_search("ÉA", IGNORE_CASE);
        assert_eq!(editor.match_count(), 3);
        assert!(editor.find(false));
        assert!(editor.find(false));
        assert_eq!(editor.selection(), 3..5);
        assert_eq!(editor.selected_text(), "éA");
    }

    #[test]
    fn whole_word_search_skips_matches_inside_longer_words() {
        let whole_word = SearchOptions {
            whole_word: true,
            ..MATCH_CASE
        };
        let mut overlapping = editor("ba a a");
        overlapping.set_search("a a", whole_word);
        assert_eq!(overlapping.match_count(), 1, "the rejected 'a a' in 'ba a'");
        assert!(overlapping.find(false));
        assert_eq!(overlapping.selection(), 3..6);

        let mut unicode = editor("Éa éab ÉA");
        unicode.set_search(
            "éa",
            SearchOptions {
                whole_word: true,
                ..IGNORE_CASE
            },
        );
        assert_eq!(unicode.match_count(), 2);

        let text = r#"{"a":123,"b":1234,"c":"A123","d":"123-4","e":"_123"}"#;
        let mut editor = editor(text);
        editor.set_search("123", MATCH_CASE);
        assert_eq!(editor.match_count(), 5);
        editor.set_search("123", whole_word);
        assert_eq!(editor.match_count(), 2);
        assert!(editor.find(false));
        assert_eq!(editor.selection(), 5..8);
        assert!(editor.find(false));
        let second = text.find("123-").unwrap();
        assert_eq!(editor.selection(), second..second + 3);
        // Edges that are not word characters always count as boundaries.
        editor.set_search(":123,", whole_word);
        assert_eq!(editor.match_count(), 1);
    }

    #[test]
    fn search_seed_uses_a_one_line_selection_or_the_word_at_the_caret() {
        let mut long = editor(&"x".repeat(MAX_SEARCH_SEED + 1));
        assert_eq!(long.search_seed(), None);
        long.select_all();
        assert_eq!(long.search_seed(), None);

        let mut editor = editor("{\"code\": \"ES-AN\",\n \"n\": 1}");
        editor.place_cursor(4);
        assert_eq!(editor.search_seed().as_deref(), Some("code"));
        editor.place_cursor(6);
        assert_eq!(
            editor.search_seed().as_deref(),
            Some("code"),
            "caret after the word"
        );
        editor.place_cursor(8);
        assert_eq!(editor.search_seed(), None, "no word next to the caret");
        editor.select_range(9, 15);
        assert_eq!(editor.search_seed().as_deref(), Some("\"ES-AN"));
        editor.select_range(10, 20);
        assert_eq!(editor.search_seed(), None, "multi-line selection");
    }

    #[test]
    fn replace_selects_first_then_replaces_and_replace_all_is_one_undo() {
        let mut editor = editor("a-b-a-b");
        editor.set_search("a", MATCH_CASE);
        assert!(!editor.replace_match("xyz"), "first press only selects");
        assert_eq!(editor.selection(), 0..1);
        assert!(editor.replace_match("xyz"));
        assert_eq!(editor.text(), "xyz-b-a-b");
        assert_eq!(editor.selected_text(), "a");

        editor.set_search("B", IGNORE_CASE);
        assert_eq!(editor.replace_all("éé"), 2);
        assert_eq!(editor.text(), "xyz-éé-a-éé");
        assert_eq!(editor.match_count(), 0);
        assert!(editor.undo());
        assert_eq!(editor.text(), "xyz-b-a-b");
        assert!(editor.redo());
        assert_eq!(editor.text(), "xyz-éé-a-éé");
    }

    #[test]
    fn xml_states_are_invalidated_from_the_edited_line() {
        let mut editor = editor("<!--\na\n-->\n<b/>");
        editor.set_kind(Kind::Xml);
        assert_eq!(editor.state_at(3), State::Text);
        assert_eq!(editor.state_at(1), State::Comment);
        editor.replace(0..4, "<a>");
        assert_eq!(editor.state_at(1), State::Text);
        assert_eq!(editor.state_at(3), State::Text);
    }

    #[test]
    fn cached_lines_are_laid_out_again_when_the_font_atlas_is_rebuilt() {
        let ctx = Context::default();
        let mut editor = editor("{\"a\": 1}");
        let id = Id::unique("editor");
        let frame = |editor: &mut Editor| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                editor.ui(ui, id, false, &theme::DARK, None);
            })
            .textures_delta
            .clear();
        };
        let galley = |editor: &Editor| editor.layouts[&(0, 0)].galley.clone();
        frame(&mut editor);
        frame(&mut editor);
        let before = galley(&editor);
        frame(&mut editor);
        assert!(
            Arc::ptr_eq(&before, &galley(&editor)),
            "unchanged atlas keeps the cache"
        );
        // Light visuals use other text options, so egui starts a new font atlas.
        ctx.set_visuals(egui::Visuals::light());
        frame(&mut editor);
        frame(&mut editor);
        assert!(!Arc::ptr_eq(&before, &galley(&editor)));
    }

    #[test]
    fn right_click_keeps_selection_inside_it_and_moves_caret_outside() {
        let ctx = Context::default();
        let mut editor = editor("hello world\nsecond line");
        let id = Id::unique("editor");
        let frame = |editor: &mut Editor, events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                editor.ui(ui, id, false, &theme::DARK, None);
            })
            .textures_delta
            .clear();
        };
        let right_click = |pos| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        frame(&mut editor, vec![]);
        editor.select_range(0, 11);
        frame(&mut editor, vec![]);
        // Well inside the first line, which is fully selected.
        frame(&mut editor, right_click(pos2(100.0, 5.0)));
        assert_eq!(editor.selection(), 0..11);
        // Second line, far right: the caret moves to its end.
        frame(&mut editor, right_click(pos2(700.0, 25.0)));
        assert_eq!(editor.selection(), 23..23);
    }

    const NESTED: &str = "{\n  \"a\": {\n    \"b\": 1,\n    \"c\": 2\n  },\n  \"d\": 3\n}";

    fn foldable(text: &str) -> Editor {
        let mut editor = editor(text);
        editor.set_folds(crate::fold::regions(text, Kind::Json));
        editor
    }

    #[test]
    fn folded_blocks_hide_their_lines_and_rows_map_back_to_lines() {
        let mut editor = foldable(NESTED);
        assert_eq!(editor.rows(), 7);
        assert!(editor.can_fold_all() && !editor.can_unfold_all());

        assert!(editor.toggle_fold(1));
        assert_eq!(editor.rows(), 5);
        let rows: Vec<_> = (0..5).map(|row| editor.line_of(row)).collect();
        assert_eq!(rows, [0, 1, 4, 5, 6]);
        let lines: Vec<_> = (0..7).map(|line| editor.row_of(line)).collect();
        assert_eq!(lines, [0, 1, 1, 1, 2, 3, 4]);

        editor.fold_all();
        assert_eq!(editor.rows(), 2);
        assert_eq!((editor.line_of(0), editor.line_of(1)), (0, 6));
        assert_eq!(editor.row_of(3), 0);
        editor.unfold_all();
        assert_eq!(editor.rows(), 7);
    }

    #[test]
    fn the_caret_leaves_folded_lines_and_moves_over_them_by_rows() {
        let mut editor = foldable(NESTED);
        let inside = editor.rope.line_to_char(2) + 2;
        editor.place_cursor(inside);
        assert!(editor.can_fold());
        editor.fold();
        // The innermost block around the caret is folded and the caret stays on its first line.
        assert_eq!(editor.line_column(), (1, editor.line_len(1)));
        assert_eq!(editor.rows(), 5);

        editor.vertical(1, false);
        assert_eq!(editor.line_column().0, 4);
        editor.vertical(-1, false);
        assert_eq!(editor.line_column().0, 1);
        assert!(editor.can_unfold());
        editor.unfold();
        assert_eq!(editor.rows(), 7);
    }

    #[test]
    fn selecting_text_inside_a_fold_unfolds_it() {
        let mut editor = foldable(NESTED);
        editor.fold_all();
        let target = editor.rope.line_to_char(3);
        editor.select_range(target, target + 3);
        assert_eq!(editor.rows(), 7);
        assert_eq!(editor.line_column().0, 3);
    }

    #[test]
    fn edits_move_folds_with_their_lines_and_drop_the_ones_they_break() {
        let mut editor = foldable(NESTED);
        assert!(editor.toggle_fold(1));
        editor.replace(0..0, "x\n");
        assert_eq!(editor.collapsed.get(&2), Some(&5));
        assert_eq!(editor.rows(), 6);

        // Typing in the lines of a fold keeps it; editing its first line only keeps it
        // while the lines of the block stay the same.
        let first_line_end = editor.rope.line_to_char(2) + editor.line_len(2);
        editor.replace(first_line_end..first_line_end, " ");
        assert_eq!(editor.collapsed.get(&2), Some(&5));
        let last = editor.rope.line_to_char(4);
        editor.replace(last..last, "\n");
        assert!(editor.collapsed.is_empty());
        assert_eq!(editor.rows(), editor.rope.len_lines());
    }

    #[test]
    fn new_folds_keep_only_the_folded_blocks_that_still_exist() {
        let mut editor = foldable(NESTED);
        assert!(editor.toggle_fold(1));
        let same = crate::fold::regions(NESTED, Kind::Json);
        editor.set_folds(same);
        assert_eq!(editor.collapsed.len(), 1);
        editor.set_folds(vec![crate::fold::Region { start: 0, end: 6 }]);
        assert!(editor.collapsed.is_empty());
        assert_eq!(editor.rows(), 7);
    }

    #[test]
    fn replace_all_and_new_text_drop_folds() {
        let mut editor = foldable(NESTED);
        editor.fold_all();
        editor.set_search("\"", MATCH_CASE);
        assert_eq!(editor.replace_all("'"), 8);
        assert_eq!(editor.rows(), editor.rope.len_lines());
        assert!(!editor.can_fold_all());

        let mut editor = foldable(NESTED);
        editor.fold_all();
        editor.set_text("{}");
        assert_eq!(editor.rows(), 1);
        assert!(!editor.can_unfold_all());
    }

    struct Screen {
        ctx: Context,
        id: Id,
    }

    impl Screen {
        fn new() -> Self {
            Self {
                ctx: Context::default(),
                id: Id::unique("editor"),
            }
        }

        fn frame(&self, editor: &mut Editor, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            self.ctx
                .run_ui(input, |ui| {
                    editor.ui(ui, self.id, false, &theme::DARK, None);
                })
                .textures_delta
                .clear();
        }

        fn press(&self, editor: &mut Editor, pos: Pos2, button: PointerButton, pressed: bool) {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ];
            self.frame(editor, events);
        }
    }

    fn metrics(ctx: &Context) -> (f32, f32) {
        let font = FontId::monospace(FONT_SIZE);
        ctx.fonts_mut(|fonts| (fonts.row_height(&font), fonts.glyph_width(&font, 'M')))
    }

    #[test]
    fn clicking_the_arrow_in_the_gutter_folds_without_moving_the_caret() {
        let screen = Screen::new();
        let mut editor = foldable("{\n  \"a\": 1\n}");
        editor.place_cursor(1);
        screen.frame(&mut editor, vec![]);
        let (row_height, char_width) = metrics(&screen.ctx);
        let arrow = pos2(char_width * 5.0, row_height * 0.5);

        screen.press(&mut editor, arrow, PointerButton::Primary, true);
        screen.press(&mut editor, arrow, PointerButton::Primary, false);
        assert_eq!(editor.rows(), 2);
        assert_eq!(editor.selection(), 1..1);

        // The same arrow, now showing a folded block, opens it again.
        screen.press(&mut editor, arrow, PointerButton::Primary, true);
        screen.press(&mut editor, arrow, PointerButton::Primary, false);
        assert_eq!(editor.rows(), 3);
        assert_eq!(editor.selection(), 1..1);

        // A line that starts no block has no arrow to click.
        let plain = pos2(char_width * 5.0, row_height * 1.5);
        screen.press(&mut editor, plain, PointerButton::Primary, true);
        screen.press(&mut editor, plain, PointerButton::Primary, false);
        assert_eq!(editor.rows(), 3);
    }

    #[test]
    fn middle_click_autoscroll_moves_the_view_towards_the_pointer() {
        let screen = Screen::new();
        let text = (0..300)
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut editor = editor(&text);
        screen.frame(&mut editor, vec![]);
        let bottom_line = |editor: &Editor| editor.layouts.keys().map(|key| key.0).max().unwrap();
        let before = bottom_line(&editor);

        let anchor = pos2(300.0, 100.0);
        screen.press(&mut editor, anchor, PointerButton::Middle, true);
        screen.press(&mut editor, anchor, PointerButton::Middle, false);
        assert!(editor.autoscroll.active());
        for _ in 0..30 {
            screen.frame(&mut editor, vec![Event::PointerMoved(pos2(300.0, 300.0))]);
        }
        assert!(bottom_line(&editor) > before + 20);
        assert_eq!(
            editor.selection(),
            0..0,
            "autoscrolling does not edit or select"
        );

        // The click that stops it is not a click on the text.
        let target = pos2(300.0, 300.0);
        screen.press(&mut editor, target, PointerButton::Primary, true);
        screen.press(&mut editor, target, PointerButton::Primary, false);
        assert!(!editor.autoscroll.active());
        assert_eq!(editor.selection(), 0..0);
    }
}
