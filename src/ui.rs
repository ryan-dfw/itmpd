//! Drawing: the LCD header, the album grid, the open album, the bottom bar.

use crate::app::{App, BOTTOM_ROWS, HEADER_ROWS, Item, Metrics, Mode, Slot, panel_layout};
use crate::library::Pv;
use crate::mpd::State;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui_image::Image;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const BG: Color = Color::Rgb(30, 30, 30);
const TOOLBAR: Color = Color::Rgb(44, 44, 46);
const LCD_BG: Color = Color::Rgb(28, 28, 30);
const LCD_BORDER: Color = Color::Rgb(72, 72, 74);
const TEXT: Color = Color::Rgb(235, 235, 235);
const DIM: Color = Color::Rgb(142, 142, 147);
const FAINT: Color = Color::Rgb(84, 84, 88);
const SELECT: Color = Color::Rgb(10, 100, 214);
const ACCENT: Color = Color::Rgb(252, 60, 68);
const PLACEHOLDER: Color = Color::Rgb(58, 58, 60);

/// Draws the frame and returns the art it wanted but didn't have.
pub fn draw(frame: &mut Frame, app: &App) -> Vec<(usize, Size)> {
    let mut wanted = Vec::new();
    let area = frame.area();
    frame
        .buffer_mut()
        .set_style(area, Style::default().bg(BG).fg(TEXT));
    let [header, list, bottom] = Layout::vertical([
        Constraint::Length(HEADER_ROWS),
        Constraint::Min(1),
        Constraint::Length(BOTTOM_ROWS),
    ])
    .areas(area);
    draw_header(frame, app, header, &mut wanted);
    draw_list(frame, app, list, &mut wanted);
    draw_bottom(frame, app, bottom);
    wanted
}

// ---- header ----

fn draw_header(frame: &mut Frame, app: &App, area: Rect, wanted: &mut Vec<(usize, Size)>) {
    frame
        .buffer_mut()
        .set_style(area, Style::default().bg(TOOLBAR));
    let side = 24.min(area.width / 4);
    let [left, middle, _right] = Layout::horizontal([
        Constraint::Length(side),
        Constraint::Min(10),
        Constraint::Length(side),
    ])
    .areas(area);

    // Transport and volume, left of the LCD.
    let play = if app.status.state == State::Play {
        "❚❚"
    } else {
        "▶ "
    };
    let controls = Line::from(vec![
        Span::styled("◀◀   ", Style::default().fg(DIM)),
        Span::styled(play, Style::default().fg(TEXT)),
        Span::styled("   ▶▶", Style::default().fg(DIM)),
    ]);
    put(
        frame.buffer_mut(),
        left.x + 3,
        left.y + 1,
        controls,
        left.width.saturating_sub(3),
    );
    if let Some(volume) = app.status.volume {
        let width = left.width.saturating_sub(6).min(14);
        let filled = (u16::from(volume) * width / 100).min(width.saturating_sub(1));
        let slider = Line::from(vec![
            Span::styled("─".repeat(usize::from(filled)), Style::default().fg(TEXT)),
            Span::styled("●", Style::default().fg(TEXT)),
            Span::styled(
                "─".repeat(usize::from(width - filled - 1)),
                Style::default().fg(FAINT),
            ),
        ]);
        put(frame.buffer_mut(), left.x + 3, left.y + 3, slider, width);
    }

    let lcd_w = middle.width.min(90);
    let lcd = Rect::new(
        middle.x + (middle.width - lcd_w) / 2,
        area.y,
        lcd_w,
        area.height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(LCD_BORDER))
        .style(Style::default().bg(LCD_BG));
    let inner = block.inner(lcd);
    frame.render_widget(block, lcd);

    let Some(now) = &app.now else { return };
    let m = app.metrics(area.width);
    let mut text = inner;
    if let Some(album) = app.now_album() {
        let art =
            Rect::new(inner.x, inner.y, m.lcd_art.width, m.lcd_art.height).intersection(inner);
        draw_cover(frame, app, album, art, m.lcd_art, wanted);
        // Same margin on the right so the text stays centered.
        let pad = m.lcd_art.width + 1;
        text = Rect::new(
            inner.x + pad,
            inner.y,
            inner.width.saturating_sub(pad * 2),
            inner.height,
        );
    }
    if text.width < 8 || text.height < 3 {
        return;
    }
    let w = usize::from(text.width);
    let lines = vec![
        Line::styled(
            fit(&now.title, w),
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            fit(&join(&now.artist, &now.album), w),
            Style::default().fg(DIM),
        ),
    ];
    frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), text);

    let elapsed = app.elapsed();
    let duration = app.status.duration;
    let start = clock(elapsed);
    let end = format!("-{}", clock((duration - elapsed).max(0.0)));
    let bar_w = text
        .width
        .saturating_sub((start.len() + end.len() + 4) as u16);
    let filled = if duration > 0.0 {
        ((elapsed / duration) * f64::from(bar_w)).round() as u16
    } else {
        0
    }
    .min(bar_w);
    let progress = Line::from(vec![
        Span::styled(format!("{start}  "), Style::default().fg(DIM)),
        Span::styled("━".repeat(usize::from(filled)), Style::default().fg(TEXT)),
        Span::styled(
            "━".repeat(usize::from(bar_w - filled)),
            Style::default().fg(FAINT),
        ),
        Span::styled(format!("  {end}"), Style::default().fg(DIM)),
    ]);
    frame.render_widget(
        Paragraph::new(progress).alignment(Alignment::Center),
        Rect::new(text.x, text.y + 2, text.width, 1),
    );
}

// ---- album grid ----

fn draw_list(frame: &mut Frame, app: &App, area: Rect, wanted: &mut Vec<(usize, Size)>) {
    let m = app.metrics(area.width);
    let items = app.items(&m);
    let start = items.iter().position(|&i| i == app.top).unwrap_or(0);
    let mut y = area.y;
    for &item in &items[start..] {
        if y >= area.bottom() {
            break;
        }
        let height = app.item_height(item, &m, area.as_size());
        let rect = Rect::new(area.x, y, area.width, height.min(area.bottom() - y));
        match item {
            Item::Row(row) => draw_row(frame, app, row, rect, &m, wanted),
            Item::Panel => draw_panel(frame, app, rect, area, &m, wanted),
        }
        y += height;
    }
}

fn draw_row(
    frame: &mut Frame,
    app: &App,
    row: usize,
    area: Rect,
    m: &Metrics,
    wanted: &mut Vec<(usize, Size)>,
) {
    let now_album = app.now_album();
    for col in 0..m.cols {
        let index = row * m.cols + col;
        let Some(album) = app.albums.get(index) else {
            break;
        };
        let x = area.x + m.margin + col as u16 * m.tile_w;
        let cover = Rect::new(x, area.y, m.cover.width, m.cover.height).intersection(area);
        draw_cover(frame, app, index, cover, m.cover, wanted);

        let width = usize::from(m.cover.width);
        let selected = index == app.selected;
        let mut title = Vec::new();
        if now_album == Some(index) {
            title.push(Span::styled("♪ ", Style::default().fg(ACCENT)));
        }
        let room = width - if now_album == Some(index) { 2 } else { 0 };
        let title_style = if selected {
            Style::default().fg(Color::White).bg(SELECT)
        } else {
            Style::default().fg(TEXT)
        };
        title.push(Span::styled(fit(&album.title, room), title_style));
        let title_y = area.y + m.cover.height;
        if title_y < area.bottom() {
            put(
                frame.buffer_mut(),
                x,
                title_y,
                Line::from(title),
                m.cover.width,
            );
        }
        if title_y + 1 < area.bottom() {
            let artist = Line::styled(fit(&album.artist, width), Style::default().fg(DIM));
            put(frame.buffer_mut(), x, title_y + 1, artist, m.cover.width);
        }
    }
}

/// Draws `album`'s art at `size` in `area`, or a placeholder while it
/// loads, when it has none, or when `area` is clipped.
fn draw_cover(
    frame: &mut Frame,
    app: &App,
    album: usize,
    area: Rect,
    size: Size,
    wanted: &mut Vec<(usize, Size)>,
) {
    if area.is_empty() {
        return;
    }
    let whole = area.width == size.width && area.height == size.height;
    if whole {
        match app.art.get(&(album, size)) {
            Some(Slot::Ready(protocol)) => {
                frame.render_widget(Image::new(protocol), area);
                return;
            }
            None => wanted.push((album, size)),
            _ => {}
        }
    }
    let buf = frame.buffer_mut();
    buf.set_style(area, Style::default().bg(PLACEHOLDER));
    if whole && area.height > 1 {
        let note = Line::styled("♪", Style::default().fg(DIM).bg(PLACEHOLDER));
        put(
            buf,
            area.x + area.width / 2,
            area.y + area.height / 2,
            note,
            1,
        );
    }
}

// ---- open album ----

fn draw_panel(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    list: Rect,
    m: &Metrics,
    wanted: &mut Vec<(usize, Size)>,
) {
    let Some(index) = app.open else { return };
    let album = &app.albums[index];
    let layout = panel_layout(album, list.width, m, list.height);

    let bg = app.colors.get(&index).copied().unwrap_or((44, 44, 46));
    let light = luma(bg) > 150.0;
    let (fg, fg2) = if light {
        (Color::Rgb(20, 20, 20), mix(bg, (20, 20, 20), 0.55))
    } else {
        (Color::Rgb(245, 245, 245), mix(bg, (245, 245, 245), 0.6))
    };
    let bg = Color::Rgb(bg.0, bg.1, bg.2);
    frame
        .buffer_mut()
        .set_style(area, Style::default().bg(bg).fg(fg));

    // The notch pointing up at the open album, as in iTunes.
    let col = (index % m.cols) as u16;
    let notch_x = area.x + m.margin + col * m.tile_w + m.cover.width / 2;
    if area.y > list.y {
        put(
            frame.buffer_mut(),
            notch_x,
            area.y - 1,
            Line::styled("▲", Style::default().fg(bg)),
            1,
        );
    }

    if layout.show_cover {
        let cover = Rect::new(
            area.x + 3,
            area.y + 1,
            m.panel_cover.width,
            m.panel_cover.height,
        )
        .intersection(area);
        draw_cover(frame, app, index, cover, m.panel_cover, wanted);
    }

    let x = area.x + layout.text_x;
    let w = layout.text_w;
    let wu = usize::from(w);
    let mut meta = Vec::new();
    if let Some(year) = &album.year {
        meta.push(year.clone());
    }
    let songs = album.tracks.len();
    meta.push(format!("{songs} song{}", if songs == 1 { "" } else { "s" }));
    let minutes = (album.duration() / 60.0).round() as u64;
    if minutes > 0 {
        meta.push(format!("{minutes} min"));
    }
    let header = [
        Line::styled(
            fit(&album.title, wu),
            Style::default().fg(fg).add_modifier(Modifier::BOLD),
        ),
        Line::styled(fit(&album.artist, wu), Style::default().fg(fg2)),
        Line::styled(fit(&meta.join(" · "), wu), Style::default().fg(fg2)),
    ];
    for (i, line) in header.into_iter().enumerate() {
        let y = area.y + 1 + i as u16;
        if y < area.bottom() {
            put(frame.buffer_mut(), x, y, line, w);
        }
    }

    // Tracks, filled down each column first.
    let first_row = if app.track % layout.track_rows >= layout.visible_rows {
        app.track % layout.track_rows + 1 - layout.visible_rows
    } else {
        0
    };
    let gap = 4;
    let col_w = (w.saturating_sub(gap * (layout.track_cols as u16 - 1))) / layout.track_cols as u16;
    let playing = app.now.as_ref().and_then(|n| n.at);
    for (i, track) in album.tracks.iter().enumerate() {
        let (col, row) = (i / layout.track_rows, i % layout.track_rows);
        if row < first_row || row >= first_row + layout.visible_rows {
            continue;
        }
        let y = area.y + 1 + 4 + (row - first_row) as u16;
        if y >= area.bottom() {
            continue;
        }
        let cx = x + col as u16 * (col_w + gap);
        let number = if playing == Some((index, i)) {
            " ▶".to_owned()
        } else {
            track
                .number
                .map_or_else(|| "  ".to_owned(), |n| format!("{n:>2}"))
        };
        // Nerd Font icons, as pvplay's annotate shows them.
        let icon = match track.pv {
            Pv::Linked => '\u{f03d}',
            Pv::Ready => '\u{f1c8}',
            Pv::Ambiguous => '\u{f059}',
            Pv::None => ' ',
        };
        let time = track.duration.map(clock).unwrap_or_default();
        let title_w = usize::from(col_w).saturating_sub(5 + time.len() + 2);
        let title = fit(&track.title, title_w);
        let pad = title_w.saturating_sub(title.width());
        let text = format!("{number} {icon} {title}{}  {time}", " ".repeat(pad));
        let style = if i == app.track {
            Style::default().fg(bg).bg(fg)
        } else {
            Style::default().fg(fg)
        };
        put(frame.buffer_mut(), cx, y, Line::styled(text, style), col_w);
    }
}

// ---- bottom bar ----

fn draw_bottom(frame: &mut Frame, app: &App, area: Rect) {
    match &app.mode {
        Mode::Search(query) => {
            let line = Line::from(vec![Span::raw("/"), Span::raw(query.as_str())]);
            frame.render_widget(Paragraph::new(line).style(Style::default().fg(TEXT)), area);
            let x = area.x + 1 + query.width() as u16;
            frame.set_cursor_position((x.min(area.right().saturating_sub(1)), area.y));
        }
        Mode::Normal => {
            if let Some(message) = &app.message {
                let line = Line::styled(
                    fit(message, usize::from(area.width)),
                    Style::default().fg(DIM),
                );
                frame.render_widget(Paragraph::new(line), area);
            }
        }
    }
}

// ---- helpers ----

/// Writes `line` at (`x`, `y`), clipped to `width` cells.
fn put(buf: &mut Buffer, x: u16, y: u16, line: Line, width: u16) {
    let area = buf.area;
    if y >= area.bottom() || x >= area.right() {
        return;
    }
    let width = width.min(area.right() - x);
    buf.set_line(x, y, &line, width);
}

/// `text` cut to `width` cells, ending in `…` when cut.
pub fn fit(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

fn join(artist: &str, album: &str) -> String {
    match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} — {album}"),
        (false, true) => artist.to_owned(),
        _ => album.to_owned(),
    }
}

pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn luma((r, g, b): (u8, u8, u8)) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> Color {
    let lerp = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color::Rgb(lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_respects_wide_characters() {
        assert_eq!(fit("abc", 3), "abc");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("涙の雨", 5), "涙の…");
        assert_eq!(fit("涙の雨", 4), "涙…");
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(272.9), "4:32");
        assert_eq!(clock(3725.0), "1:02:05");
    }
}
