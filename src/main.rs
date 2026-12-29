//! itmpd: an album-oriented MPD client for the terminal.

mod app;
mod art;
mod library;
mod mpd;
mod pvplay;
mod ui;

use anyhow::Result;
use app::{App, BOTTOM_ROWS, HEADER_ROWS};
use crossterm::event::{
    self, Event, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::supports_keyboard_enhancement;
use ratatui::layout::Size;
use ratatui_image::FontSize;
use ratatui_image::picker::{Picker, ProtocolType};
use std::io::stdout;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const FRAME_INTERVAL: Duration = Duration::from_millis(100);

/// Set by SIGHUP/SIGTERM, so closing the terminal still stops pvplay.
static HANGUP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_hangup(_: libc::c_int) {
    HANGUP.store(true, Ordering::SeqCst);
}

fn main() -> ExitCode {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(libc::SIGHUP, on_hangup as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_hangup as *const () as libc::sighandler_t);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("itmpd: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let address = mpd::address();
    let mut client = mpd::Mpd::connect(&address)?;
    let albums = library::load(&mut client)?;
    let (mut pvplay, pvplay_note) = pvplay::Pvplay::start();

    let mut terminal = ratatui::init();
    // Lets Shift+Enter and Cmd+arrows arrive as distinct keys where the
    // terminal supports it.
    let enhanced = matches!(supports_keyboard_enhancement(), Ok(true));
    if enhanced {
        let _ = execute!(
            stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
            previous(info);
        }));
    }
    let picker = picker();
    let font = picker.font_size();
    let art = art::spawn(address.clone(), picker);

    let mut app = App::new(albums, client, address, font, art);
    app.message = pvplay_note;

    let result = (|| -> Result<()> {
        let mut last_poll = Instant::now();
        let mut last_size = terminal.size()?;
        while !app.quit && !HANGUP.load(Ordering::SeqCst) {
            if app.needs_poll || last_poll.elapsed() >= POLL_INTERVAL {
                app.poll();
                last_poll = Instant::now();
                if let Some(note) = pvplay.check() {
                    app.message = Some(note);
                }
            }
            app.receive_art();

            let size = terminal.size()?;
            if size != last_size {
                app.clear_art();
                last_size = size;
            }
            let list = list_size(size);
            app.fix_scroll(list);
            let mut wanted = Vec::new();
            terminal.draw(|frame| wanted = ui::draw(frame, &app))?;
            app.request_art(wanted);

            if event::poll(FRAME_INTERVAL)?
                && let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
            {
                app.key(key, list);
            }
        }
        Ok(())
    })();

    if enhanced {
        let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();
    pvplay.stop();
    result
}

fn list_size(terminal: Size) -> Size {
    Size::new(
        terminal.width,
        terminal.height.saturating_sub(HEADER_ROWS + BOTTOM_ROWS),
    )
}

/// Image protocol: iTerm2 unless `ITMPD_IMAGES` says `kitty`, `sixel`,
/// `halfblocks`, or `auto` (whatever the terminal reports).
///
/// The cell size comes from the terminal's window-size report when it has
/// one, which avoids querying the terminal over stdin; an unanswered query
/// leaves a thread behind that swallows the next keypress.
fn picker() -> Picker {
    let protocol = match std::env::var("ITMPD_IMAGES").as_deref() {
        Ok("auto") => return Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks()),
        Ok("kitty") => ProtocolType::Kitty,
        Ok("sixel") => ProtocolType::Sixel,
        Ok("halfblocks") => ProtocolType::Halfblocks,
        _ => ProtocolType::Iterm2,
    };
    let mut picker = match crossterm::terminal::window_size() {
        Ok(size) if size.width > 0 && size.height > 0 && size.columns > 0 && size.rows > 0 =>
        {
            #[allow(deprecated)]
            Picker::from_fontsize(FontSize {
                width: size.width / size.columns,
                height: size.height / size.rows,
            })
        }
        _ => Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks()),
    };
    picker.set_protocol_type(protocol);
    picker
}
