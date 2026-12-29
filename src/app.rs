//! Application state: selection, the open album, scrolling, and the MPD
//! commands behind each key.

use crate::art::{self, Reply};
use crate::library::{self, Album};
use crate::mpd::{self, Mpd, State, Status, quote};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Size;
use ratatui_image::FontSize;
use ratatui_image::protocol::Protocol;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

/// Cover width in the grid, in cells. Height follows from the font so
/// covers stay square.
const COVER_COLUMNS: u16 = 18;
const PANEL_COVER_COLUMNS: u16 = 28;
const LCD_ART_ROWS: u16 = 3;
pub const HEADER_ROWS: u16 = 5;
pub const BOTTOM_ROWS: u16 = 1;

/// Sizes derived from the terminal width and font.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub cover: Size,
    pub tile_w: u16,
    pub tile_h: u16,
    pub cols: usize,
    /// Left offset of the grid, centering it.
    pub margin: u16,
    pub panel_cover: Size,
    pub lcd_art: Size,
}

impl Metrics {
    pub fn new(font: FontSize, width: u16) -> Self {
        let ratio = f32::from(font.width.max(1)) / f32::from(font.height.max(1));
        let rows_for = |cols: u16| ((f32::from(cols) * ratio).round() as u16).max(1);
        let cols_for = |rows: u16| ((f32::from(rows) / ratio).round() as u16).max(1);
        let cover = Size::new(COVER_COLUMNS, rows_for(COVER_COLUMNS));
        let gap = 3;
        let tile_w = cover.width + gap;
        let cols = usize::from((width.saturating_sub(4) + gap) / tile_w).max(1);
        let grid_w = (cols as u16 * tile_w).saturating_sub(gap);
        Self {
            cover,
            tile_w,
            tile_h: cover.height + 3,
            cols,
            margin: width.saturating_sub(grid_w) / 2,
            panel_cover: Size::new(PANEL_COVER_COLUMNS, rows_for(PANEL_COVER_COLUMNS)),
            lcd_art: Size::new(cols_for(LCD_ART_ROWS), LCD_ART_ROWS),
        }
    }
}

/// Geometry of the open album's panel.
#[derive(Debug, Clone, Copy)]
pub struct PanelLayout {
    pub height: u16,
    pub show_cover: bool,
    /// Left edge of the text, relative to the panel.
    pub text_x: u16,
    pub text_w: u16,
    pub track_cols: usize,
    pub track_rows: usize,
    /// Track rows that fit.
    pub visible_rows: usize,
}

const PANEL_PAD_X: u16 = 3;
const PANEL_HEADER_ROWS: u16 = 4;

pub fn panel_layout(album: &Album, width: u16, m: &Metrics, max_height: u16) -> PanelLayout {
    let show_cover = width >= m.panel_cover.width + PANEL_PAD_X * 3 + 30;
    let text_x = if show_cover {
        PANEL_PAD_X + m.panel_cover.width + PANEL_PAD_X
    } else {
        PANEL_PAD_X
    };
    let text_w = width.saturating_sub(text_x + PANEL_PAD_X);
    let n = album.tracks.len().max(1);
    let track_cols = if n > 6 && text_w >= 80 { 2 } else { 1 };
    let track_rows = n.div_ceil(track_cols);
    let cover_h = if show_cover { m.panel_cover.height } else { 0 };
    let content = cover_h.max(PANEL_HEADER_ROWS + track_rows as u16);
    let height = (content + 2).min(max_height.max(PANEL_HEADER_ROWS + 3));
    let visible_rows = usize::from(height.saturating_sub(2 + PANEL_HEADER_ROWS)).max(1);
    PanelLayout {
        height,
        show_cover,
        text_x,
        text_w,
        track_cols,
        track_rows,
        visible_rows,
    }
}

/// One vertical slice of the album list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Row(usize),
    Panel,
}

pub enum Mode {
    Normal,
    Search(String),
}

pub enum Slot {
    Pending,
    Ready(Protocol),
    Missing,
}

/// What MPD is playing.
#[derive(Debug, Default, Clone)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Position in the library, if the file is in it.
    pub at: Option<(usize, usize)>,
}

pub struct App {
    pub albums: Vec<Album>,
    pub selected: usize,
    pub open: Option<usize>,
    pub track: usize,
    pub top: Item,
    pub mode: Mode,
    pub message: Option<String>,
    pub status: Status,
    pub status_at: Instant,
    pub now: Option<NowPlaying>,
    pub font: FontSize,
    pub art: HashMap<(usize, Size), Slot>,
    pub colors: HashMap<usize, (u8, u8, u8)>,
    pub quit: bool,
    pub needs_poll: bool,
    /// Grid columns at the last layout.
    cols: usize,
    files: HashMap<String, (usize, usize)>,
    mpd: Option<Mpd>,
    address: String,
    art_tx: Sender<art::Request>,
    art_rx: Receiver<Reply>,
}

impl App {
    pub fn new(
        albums: Vec<Album>,
        mpd: Mpd,
        address: String,
        font: FontSize,
        art: (Sender<art::Request>, Receiver<Reply>),
    ) -> Self {
        let files = albums
            .iter()
            .enumerate()
            .flat_map(|(a, album)| {
                album
                    .tracks
                    .iter()
                    .enumerate()
                    .map(move |(t, track)| (track.file.clone(), (a, t)))
            })
            .collect();
        let mut app = Self {
            albums,
            selected: 0,
            open: None,
            track: 0,
            top: Item::Row(0),
            mode: Mode::Normal,
            message: None,
            status: Status::default(),
            status_at: Instant::now(),
            now: None,
            font,
            art: HashMap::new(),
            colors: HashMap::new(),
            quit: false,
            needs_poll: true,
            cols: 1,
            files,
            mpd: Some(mpd),
            address,
            art_tx: art.0,
            art_rx: art.1,
        };
        app.poll();
        if let Some((album, _)) = app.now.as_ref().and_then(|n| n.at) {
            app.selected = album;
        }
        app
    }

    pub fn metrics(&self, width: u16) -> Metrics {
        Metrics::new(self.font, width)
    }

    /// Runs `f` against MPD, reconnecting if needed. Errors go to the
    /// bottom bar; a dropped connection is retried on the next call.
    fn with_mpd<T>(&mut self, f: impl FnOnce(&mut Mpd) -> anyhow::Result<T>) -> Option<T> {
        if self.mpd.is_none() {
            self.mpd = Mpd::connect(&self.address).ok();
        }
        let Some(mpd) = self.mpd.as_mut() else {
            self.message = Some(format!("MPD unreachable at {}", self.address));
            return None;
        };
        match f(mpd) {
            Ok(value) => Some(value),
            Err(e) => {
                let text = e.to_string();
                if !text.starts_with("MPD: ACK") {
                    self.mpd = None;
                }
                self.message = Some(text);
                None
            }
        }
    }

    pub fn poll(&mut self) {
        self.needs_poll = false;
        let Some((status, song)) = self.with_mpd(|mpd| {
            let status = mpd.command("status")?;
            let song = mpd.command("currentsong")?;
            Ok((status, song))
        }) else {
            return;
        };
        self.status = Status::parse(&status);
        self.status_at = Instant::now();
        self.now = mpd::get(&song, "file").map(|file| NowPlaying {
            title: mpd::get(&song, "title").unwrap_or(file).to_owned(),
            artist: mpd::get(&song, "artist").unwrap_or_default().to_owned(),
            album: mpd::get(&song, "album").unwrap_or_default().to_owned(),
            at: self.files.get(file).copied(),
        });
    }

    /// Elapsed time, advanced locally between polls.
    pub fn elapsed(&self) -> f64 {
        let mut elapsed = self.status.elapsed;
        if self.status.state == State::Play {
            elapsed += self.status_at.elapsed().as_secs_f64();
        }
        if self.status.duration > 0.0 {
            elapsed.min(self.status.duration)
        } else {
            elapsed
        }
    }

    pub fn now_album(&self) -> Option<usize> {
        self.now.as_ref()?.at.map(|(a, _)| a)
    }

    // ---- art ----

    pub fn receive_art(&mut self) {
        while let Ok(reply) = self.art_rx.try_recv() {
            match reply {
                Reply::Image {
                    album,
                    size,
                    protocol,
                } => {
                    let slot = protocol.map_or(Slot::Missing, Slot::Ready);
                    self.art.insert((album, size), slot);
                }
                Reply::Color { album, rgb } => {
                    self.colors.insert(album, rgb);
                }
            }
        }
    }

    pub fn request_art(&mut self, wanted: Vec<(usize, Size)>) {
        for (album, size) in wanted {
            if self.art.contains_key(&(album, size)) {
                continue;
            }
            let Some(track) = self.albums.get(album).and_then(|a| a.tracks.first()) else {
                continue;
            };
            let request = art::Request {
                album,
                uri: track.file.clone(),
                size,
            };
            if self.art_tx.send(request).is_ok() {
                self.art.insert((album, size), Slot::Pending);
            }
        }
    }

    /// Drops encoded art when the terminal is resized; sizes may change.
    pub fn clear_art(&mut self) {
        self.art.clear();
    }

    // ---- layout ----

    pub fn items(&self, m: &Metrics) -> Vec<Item> {
        let rows = self.albums.len().div_ceil(m.cols);
        let open_row = self.open.map(|a| a / m.cols);
        let mut items = Vec::with_capacity(rows + 1);
        for row in 0..rows {
            items.push(Item::Row(row));
            if open_row == Some(row) {
                items.push(Item::Panel);
            }
        }
        items
    }

    pub fn item_height(&self, item: Item, m: &Metrics, area: Size) -> u16 {
        match item {
            Item::Row(_) => m.tile_h,
            Item::Panel => match self.open.and_then(|a| self.albums.get(a)) {
                Some(album) => panel_layout(album, area.width, m, area.height).height,
                None => 0,
            },
        }
    }

    /// Keeps the selection (and the open panel) on screen. `area` is the
    /// album list's size.
    pub fn fix_scroll(&mut self, area: Size) {
        let m = self.metrics(area.width);
        self.cols = m.cols;
        let items = self.items(&m);
        if items.is_empty() {
            return;
        }
        let heights: Vec<u16> = items
            .iter()
            .map(|&i| self.item_height(i, &m, area))
            .collect();
        let index_of = |item: Item| items.iter().position(|&i| i == item);
        let mut top = index_of(self.top).unwrap_or(0);

        let show = |target: usize, top: &mut usize| {
            if target < *top {
                *top = target;
            }
            while *top < target && heights[*top..=target].iter().sum::<u16>() > area.height {
                *top += 1;
            }
        };
        let row = self.selected / m.cols;
        if let Some(row_index) = index_of(Item::Row(row)) {
            show(row_index, &mut top);
        }
        if self.open.is_some()
            && let Some(panel) = index_of(Item::Panel)
        {
            show(panel, &mut top);
        }
        // Don't leave empty space below the last row.
        while top > 0 && heights[top - 1..].iter().sum::<u16>() <= area.height {
            top -= 1;
        }
        self.top = items[top];
    }

    // ---- keys ----

    pub fn key(&mut self, key: KeyEvent, list: Size) {
        if !matches!(self.mode, Mode::Search(_)) {
            self.message = None;
        }
        if let Mode::Search(query) = &mut self.mode {
            match key.code {
                KeyCode::Esc => self.mode = Mode::Normal,
                KeyCode::Enter => {
                    let query = std::mem::take(query);
                    self.mode = Mode::Normal;
                    self.search(&query);
                }
                KeyCode::Backspace => {
                    if query.pop().is_none() {
                        self.mode = Mode::Normal;
                    }
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) =>
                {
                    query.push(c);
                }
                _ => {}
            }
            return;
        }

        let m = self.metrics(list.width);
        let modifier = key
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('/') => self.mode = Mode::Search(String::new()),
            KeyCode::Char(' ') => self.toggle_pause(),
            KeyCode::Right if modifier => self.simple("next"),
            KeyCode::Left if modifier => self.simple("previous"),
            KeyCode::Up if modifier => self.volume(5),
            KeyCode::Down if modifier => self.volume(-5),
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => self.toggle_open(),
            KeyCode::Tab => self.toggle_open(),
            KeyCode::Esc => self.close(),
            KeyCode::Enter => match self.open {
                Some(album) => self.play(album, self.track),
                None => self.play(self.selected, 0),
            },
            KeyCode::Left => self.move_by(-1),
            KeyCode::Right => self.move_by(1),
            KeyCode::Up if self.open.is_some() => self.track = self.track.saturating_sub(1),
            KeyCode::Down if self.open.is_some() => {
                let last = self
                    .open
                    .map_or(0, |a| self.albums[a].tracks.len().saturating_sub(1));
                self.track = (self.track + 1).min(last);
            }
            KeyCode::Up => self.move_by(-(m.cols as isize)),
            KeyCode::Down => self.move_by(m.cols as isize),
            _ => {}
        }
    }

    fn move_by(&mut self, delta: isize) {
        if self.albums.is_empty() {
            return;
        }
        let last = self.albums.len() - 1;
        let target = self.selected.saturating_add_signed(delta);
        self.selected = if delta < 0 && self.selected < delta.unsigned_abs() {
            self.selected
        } else {
            target.min(last)
        };
        if self.open.is_some() {
            self.open_selected();
        }
    }

    fn open_selected(&mut self) {
        self.open = Some(self.selected);
        self.track = match self.now.as_ref().and_then(|n| n.at) {
            Some((album, track)) if album == self.selected => track,
            _ => 0,
        };
    }

    fn toggle_open(&mut self) {
        if self.open == Some(self.selected) {
            self.close();
        } else if !self.albums.is_empty() {
            self.open_selected();
        }
    }

    fn close(&mut self) {
        if self.open.take().is_some() && self.top == Item::Panel {
            self.top = Item::Row(self.selected / self.cols);
        }
    }

    fn search(&mut self, query: &str) {
        match library::find(&self.albums, query) {
            Some(album) => {
                self.selected = album;
                self.close();
            }
            None => self.message = Some(format!("No match: {query}")),
        }
    }

    // ---- playback ----

    /// Replaces the queue with `album` and plays from `track`. The queue
    /// holds only this album, so playback stops when it ends.
    fn play(&mut self, album: usize, track: usize) {
        let Some(album) = self.albums.get(album) else {
            return;
        };
        let mut commands = vec!["clear".to_owned()];
        commands.extend(
            album
                .tracks
                .iter()
                .map(|t| format!("add {}", quote(&t.file))),
        );
        commands.extend(["random 0", "repeat 0", "single 0"].map(String::from));
        commands.push(format!("play {track}"));
        self.with_mpd(|mpd| mpd.command_list(&commands));
        self.needs_poll = true;
    }

    fn toggle_pause(&mut self) {
        let command = match self.status.state {
            State::Play => "pause 1",
            State::Pause => "pause 0",
            State::Stop => "play",
        };
        self.simple(command);
    }

    fn volume(&mut self, delta: i16) {
        let Some(volume) = self.status.volume else {
            self.message = Some("MPD reports no volume control".into());
            return;
        };
        let target = (i16::from(volume) + delta).clamp(0, 100);
        self.simple(&format!("setvol {target}"));
    }

    fn simple(&mut self, command: &str) {
        self.with_mpd(|mpd| mpd.command(command).map(drop));
        self.needs_poll = true;
    }
}
