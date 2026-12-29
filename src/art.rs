//! Album art, fetched from MPD and encoded for the terminal on a worker
//! thread so the UI never waits on it.

use crate::mpd::Mpd;
use image::DynamicImage;
use image::imageops::FilterType;
use ratatui::layout::Size;
use ratatui_image::Resize;
use ratatui_image::picker::Picker;
use ratatui_image::protocol::Protocol;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

/// Art for `album` at `size` terminal cells.
pub struct Request {
    pub album: usize,
    /// Any track of the album; MPD looks up art per file.
    pub uri: String,
    pub size: Size,
}

pub enum Reply {
    /// `None` when the album has no art.
    Image {
        album: usize,
        size: Size,
        protocol: Option<Protocol>,
    },
    /// Average color of the album's art, sent once per album.
    Color { album: usize, rgb: (u8, u8, u8) },
}

pub fn spawn(address: String, picker: Picker) -> (Sender<Request>, Receiver<Reply>) {
    let (request_tx, request_rx) = mpsc::channel::<Request>();
    let (reply_tx, reply_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut mpd: Option<Mpd> = None;
        let mut images: HashMap<usize, Option<DynamicImage>> = HashMap::new();
        for request in request_rx {
            let image = images.entry(request.album).or_insert_with(|| {
                let image = fetch(&mut mpd, &address, &request.uri);
                if let Some(image) = &image {
                    let rgb = average_color(image);
                    let _ = reply_tx.send(Reply::Color {
                        album: request.album,
                        rgb,
                    });
                }
                image
            });
            let protocol = image
                .as_ref()
                .and_then(|image| encode(&picker, image, request.size));
            let reply = Reply::Image {
                album: request.album,
                size: request.size,
                protocol,
            };
            if reply_tx.send(reply).is_err() {
                return;
            }
        }
    });
    (request_tx, reply_rx)
}

/// Embedded art first, then a cover file in the album's folder.
fn fetch(mpd: &mut Option<Mpd>, address: &str, uri: &str) -> Option<DynamicImage> {
    if mpd.is_none() {
        let mut client = Mpd::connect(address).ok()?;
        let _ = client.command("binarylimit 1048576");
        *mpd = Some(client);
    }
    let client = mpd.as_mut()?;
    let mut bytes = None;
    for command in ["readpicture", "albumart"] {
        match client.read_binary(command, uri) {
            Ok(Some(data)) => {
                bytes = Some(data);
                break;
            }
            Ok(None) => {}
            Err(_) if command == "readpicture" => {}
            Err(_) => {
                *mpd = None;
                return None;
            }
        }
    }
    image::load_from_memory(&bytes?).ok()
}

fn encode(picker: &Picker, image: &DynamicImage, size: Size) -> Option<Protocol> {
    let font = picker.font_size();
    let width = u32::from(size.width) * u32::from(font.width);
    let height = u32::from(size.height) * u32::from(font.height);
    let image = image.resize_to_fill(width, height, FilterType::Triangle);
    picker.new_protocol(image, size, Resize::Fit(None)).ok()
}

fn average_color(image: &DynamicImage) -> (u8, u8, u8) {
    let small = image.thumbnail_exact(16, 16).to_rgb8();
    let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
    for pixel in small.pixels() {
        r += u32::from(pixel[0]);
        g += u32::from(pixel[1]);
        b += u32::from(pixel[2]);
    }
    let n = 16 * 16;
    ((r / n) as u8, (g / n) as u8, (b / n) as u8)
}
