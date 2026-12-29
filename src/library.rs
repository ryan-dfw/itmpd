//! The album list: loaded from MPD, grouped into albums, sorted, searched.

use crate::mpd::{Mpd, Pair, quote};
use anyhow::Result;
use id3::{Tag, TagLike};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Extensions of video files, which are never shown as tracks.
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts",
];

/// A track's music video, following pvplay's conventions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pv {
    #[default]
    None,
    /// Has `pv` and `pv_in_ms` stickers, so pvplay will play its video.
    Linked,
    /// Not linked, but exactly one `.mp4` in the artist's `[pv]` folder
    /// matches its title.
    Ready,
    /// Not linked, and several videos match its title.
    Ambiguous,
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    /// URI relative to MPD's music directory.
    pub file: String,
    pub title: String,
    pub number: Option<u32>,
    pub disc: Option<u32>,
    pub duration: Option<f64>,
    pub pv: Pv,
}

#[derive(Debug, Clone, Default)]
pub struct Album {
    pub artist: String,
    pub title: String,
    pub year: Option<String>,
    /// Lowercased Sort Album Artist / Sort Artist / Album Artist / Artist.
    pub artist_key: String,
    /// Lowercased Sort Album / Album.
    pub album_key: String,
    pub tracks: Vec<Track>,
    /// Whether MPD reported the sort tags behind the keys.
    has_artist_sort: bool,
    has_album_sort: bool,
}

impl Album {
    pub fn duration(&self) -> f64 {
        self.tracks.iter().filter_map(|t| t.duration).sum()
    }
}

/// Tags of one song, as MPD reports them.
#[derive(Debug, Default)]
struct Song {
    tags: HashMap<String, String>,
}

impl Song {
    fn tag(&self, key: &str) -> Option<&str> {
        self.tags
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
    }
}

/// Splits a `listallinfo`/`lsinfo` reply into songs, skipping directories
/// and playlists.
fn songs(pairs: Vec<Pair>) -> Vec<Song> {
    let mut songs = Vec::new();
    let mut current: Option<Song> = None;
    for (key, value) in pairs {
        match key.as_str() {
            "file" => {
                songs.extend(current.take());
                let mut song = Song::default();
                song.tags.insert(key, value);
                current = Some(song);
            }
            "directory" | "playlist" => songs.extend(current.take()),
            _ => {
                if let Some(song) = current.as_mut() {
                    song.tags.entry(key).or_insert(value);
                }
            }
        }
    }
    songs.extend(current);
    songs
}

/// Leading number of a tag like `3` or `3/12`.
fn leading_number(value: &str) -> Option<u32> {
    let digits: String = value
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn file_stem(file: &str) -> String {
    let name = file.rsplit('/').next().unwrap_or(file);
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => name.to_owned(),
    }
}

/// Loads every song, one top-level directory at a time so no single reply
/// grows past MPD's output buffer.
pub fn load(mpd: &mut Mpd) -> Result<Vec<Album>> {
    let root = mpd.command("lsinfo")?;
    let directories: Vec<String> = root
        .iter()
        .filter(|(k, _)| k == "directory")
        .map(|(_, v)| v.clone())
        .collect();
    let mut all = songs(root);
    for directory in directories {
        all.extend(songs(
            mpd.command(&format!("listallinfo {}", quote(&directory)))?,
        ));
    }
    let mut albums = group(all);
    if let Some(root) = music_directory() {
        read_sort_tags(&mut albums, &root);
        sort(&mut albums);
    }

    let linked = linked_songs(mpd);
    let mut candidates: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for track in albums.iter_mut().flat_map(|a| a.tracks.iter_mut()) {
        if linked.contains(&track.file) {
            track.pv = Pv::Linked;
            continue;
        }
        let Some(dir) = pv_dir(&track.file) else {
            continue;
        };
        let videos = candidates
            .entry(dir)
            .or_insert_with_key(|dir| pv_videos(mpd, dir));
        track.pv = match videos.get(&match_key(&track.title)) {
            Some(1) => Pv::Ready,
            Some(_) => Pv::Ambiguous,
            None => Pv::None,
        };
    }
    Ok(albums)
}

/// MPD's `music_directory`, from the first config file MPD itself would
/// read. `None` if there's no readable config.
fn music_directory() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let configs = [
        config_home.join("mpd/mpd.conf"),
        home.join(".mpdconf"),
        home.join(".mpd/mpd.conf"),
        PathBuf::from("/etc/mpd.conf"),
    ];
    let text = configs
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())?;
    parse_music_directory(&text, &home)
}

fn parse_music_directory(config: &str, home: &Path) -> Option<PathBuf> {
    config.lines().find_map(|line| {
        let value = line
            .trim()
            .strip_prefix("music_directory")?
            .trim()
            .trim_matches('"');
        Some(match value.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(value),
        })
    })
}

/// Fills in sort keys MPD didn't report by reading the ID3 tag of each
/// album's first track. MPD skips ID3v2.2's three-letter frames (`TSA`,
/// `TS2`, `TSP`), which iTunes still writes.
fn read_sort_tags(albums: &mut [Album], root: &Path) {
    for album in albums
        .iter_mut()
        .filter(|a| !a.has_album_sort || !a.has_artist_sort)
    {
        let Some(track) = album.tracks.first() else {
            continue;
        };
        let Ok(tag) = Tag::read_from_path(root.join(&track.file)) else {
            continue;
        };
        let text = |ids: &[&str]| {
            ids.iter().find_map(|id| {
                tag.get(id)
                    .and_then(|frame| frame.content().text())
                    .filter(|text| !text.trim().is_empty())
                    .map(str::to_lowercase)
            })
        };
        if !album.has_album_sort
            && let Some(key) = text(&["TSOA", "TSA"])
        {
            album.album_key = key;
        }
        if !album.has_artist_sort
            && let Some(key) = text(&["TSO2", "TS2", "TSOP", "TSP"])
        {
            album.artist_key = key;
        }
    }
}

/// Whether `file` is a video, a macOS `._` metadata file, or inside a
/// `[pv]` folder.
fn excluded(file: &str) -> bool {
    let path = Path::new(file);
    let metadata = path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("._"));
    let in_pv_dir = path.parent().is_some_and(|dir| {
        dir.components()
            .any(|c| c.as_os_str().to_string_lossy().contains("[pv]"))
    });
    let is_video = path
        .extension()
        .is_some_and(|ext| VIDEO_EXTENSIONS.iter().any(|v| ext.eq_ignore_ascii_case(v)));
    metadata || in_pv_dir || is_video
}

/// Songs pvplay can play a video for: a non-blank `pv` sticker and a
/// whole-number `pv_in_ms`. Empty if MPD has no sticker database.
fn linked_songs(mpd: &mut Mpd) -> HashSet<String> {
    let stickers = |mpd: &mut Mpd, name: &str| -> HashMap<String, String> {
        let pairs = mpd
            .command(&format!("sticker find song \"\" {name}"))
            .unwrap_or_default();
        let mut found = HashMap::new();
        let mut file = None;
        for (key, value) in pairs {
            match key.as_str() {
                "file" => file = Some(value),
                "sticker" => {
                    if let (Some(file), Some((_, value))) = (file.take(), value.split_once('=')) {
                        found.insert(file, value.to_owned());
                    }
                }
                _ => {}
            }
        }
        found
    };
    let pv = stickers(mpd, "pv");
    let offsets = stickers(mpd, "pv_in_ms");
    pv.into_iter()
        .filter(|(file, video)| {
            !video.trim().is_empty()
                && offsets
                    .get(file)
                    .is_some_and(|ms| ms.parse::<i64>().is_ok())
        })
        .map(|(file, _)| file)
        .collect()
}

/// The `[pv]` folder for a track at `Artist/Album/Track`:
/// `Artist/Artist [pv]`, as pvplay expects.
fn pv_dir(file: &str) -> Option<String> {
    let artist_dir = Path::new(file).parent()?.parent()?;
    let artist = artist_dir.file_name()?.to_str()?;
    Some(
        artist_dir
            .join(format!("{artist} [pv]"))
            .to_string_lossy()
            .into_owned(),
    )
}

/// `.mp4` files in `dir`, counted by [`match_key`] of their title. Empty if
/// the folder doesn't exist.
fn pv_videos(mpd: &mut Mpd, dir: &str) -> HashMap<String, usize> {
    let mut videos = HashMap::new();
    for (key, name) in mpd
        .command(&format!("listfiles {}", quote(dir)))
        .unwrap_or_default()
    {
        let path = Path::new(&name);
        if key != "file"
            || name.starts_with('.')
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let key = match_key(title_from_pv_stem(&stem));
        if !key.is_empty() {
            *videos.entry(key).or_insert(0) += 1;
        }
    }
    videos
}

/// A title reduced for matching: lowercase letters and digits only.
fn match_key(value: &str) -> String {
    value
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// A video's title from its file stem, without a leading track number
/// (`03 Song` → `Song`).
fn title_from_pv_stem(stem: &str) -> &str {
    match stem.split_once(' ') {
        Some((prefix, title))
            if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) =>
        {
            title
        }
        _ => stem,
    }
}

fn group(songs: Vec<Song>) -> Vec<Album> {
    let mut albums: HashMap<(String, String), Album> = HashMap::new();
    for song in songs {
        let Some(file) = song.tag("file").map(str::to_owned) else {
            continue;
        };
        if excluded(&file) {
            continue;
        }
        let artist = song
            .tag("albumartist")
            .or(song.tag("artist"))
            .unwrap_or("Unknown Artist")
            .to_owned();
        let title = song.tag("album").unwrap_or("Unknown Album").to_owned();
        let album = albums
            .entry((artist.clone(), title.clone()))
            .or_insert_with(|| Album {
                has_artist_sort: song
                    .tag("albumartistsort")
                    .or(song.tag("artistsort"))
                    .is_some(),
                has_album_sort: song.tag("albumsort").is_some(),
                artist_key: song
                    .tag("albumartistsort")
                    .or(song.tag("artistsort"))
                    .unwrap_or(&artist)
                    .to_lowercase(),
                album_key: song.tag("albumsort").unwrap_or(&title).to_lowercase(),
                artist,
                title,
                ..Album::default()
            });
        if album.year.is_none() {
            album.year = song.tag("date").map(|d| d.chars().take(4).collect());
        }
        album.tracks.push(Track {
            title: song
                .tag("title")
                .map(str::to_owned)
                .unwrap_or_else(|| file_stem(&file)),
            number: song.tag("track").and_then(leading_number),
            disc: song.tag("disc").and_then(leading_number),
            duration: song
                .tag("duration")
                .or(song.tag("time"))
                .and_then(|d| d.parse().ok()),
            file,
            pv: Pv::None,
        });
    }
    let mut albums: Vec<Album> = albums.into_values().collect();
    for album in &mut albums {
        album.tracks.sort_by(|a, b| {
            (a.disc.unwrap_or(0), a.number.unwrap_or(u32::MAX), &a.file).cmp(&(
                b.disc.unwrap_or(0),
                b.number.unwrap_or(u32::MAX),
                &b.file,
            ))
        });
    }
    sort(&mut albums);
    albums
}

/// Sort Artist A–Z, then Sort Album, both as plain case-insensitive text.
pub fn sort(albums: &mut [Album]) {
    albums.sort_by(|a, b| {
        (&a.artist_key, &a.album_key, &a.title).cmp(&(&b.artist_key, &b.album_key, &b.title))
    });
}

/// The first album whose artist starts with `query`; failing that, the
/// first album whose title does. Case-insensitive.
pub fn find(albums: &[Album], query: &str) -> Option<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }
    albums
        .iter()
        .position(|a| {
            a.artist.to_lowercase().starts_with(&query) || a.artist_key.starts_with(&query)
        })
        .or_else(|| {
            albums.iter().position(|a| {
                a.title.to_lowercase().starts_with(&query) || a.album_key.starts_with(&query)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(lines: &[&str]) -> Vec<Pair> {
        lines
            .iter()
            .map(|l| {
                let (k, v) = l.split_once(": ").unwrap();
                (k.to_ascii_lowercase(), v.to_owned())
            })
            .collect()
    }

    fn album(
        artist: &str,
        artist_sort: Option<&str>,
        title: &str,
        album_sort: Option<&str>,
    ) -> Vec<Pair> {
        let mut lines = vec![
            format!("file: {artist}/{title}/01.mp3"),
            format!("Artist: {artist}"),
            format!("Album: {title}"),
            "Title: Song".to_owned(),
        ];
        if let Some(s) = artist_sort {
            lines.push(format!("ArtistSort: {s}"));
        }
        if let Some(s) = album_sort {
            lines.push(format!("AlbumSort: {s}"));
        }
        pairs(&lines.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn titles(albums: &[Album]) -> Vec<&str> {
        albums.iter().map(|a| a.title.as_str()).collect()
    }

    #[test]
    fn sorts_by_sort_album_within_artist() {
        let mut input = Vec::new();
        input.extend(album("Royz", None, "TEARS", Some("Royz 02")));
        input.extend(album("Royz", None, "Half", Some("Royz 01.5")));
        input.extend(album("Royz", None, "First", Some("Royz 01")));
        input.extend(album("Royz", None, "Twelfth", Some("Royz 2")));
        let albums = group(songs(input));
        assert_eq!(titles(&albums), ["First", "Half", "TEARS", "Twelfth"]);
    }

    #[test]
    fn sorts_artists_by_sort_name_ignoring_case() {
        let mut input = Vec::new();
        input.extend(album("the Zebras", Some("Zebras"), "Z", None));
        input.extend(album("Apple", None, "A", None));
        input.extend(album("banana", None, "B", None));
        input.extend(album("The Moon", Some("Moon"), "M", None));
        let albums = group(songs(input));
        assert_eq!(titles(&albums), ["A", "B", "M", "Z"]);
    }

    #[test]
    fn find_prefers_artist_then_album() {
        let mut input = Vec::new();
        input.extend(album("Royz", None, "First", Some("Royz 01")));
        input.extend(album("Royz", None, "TEARS", Some("Royz 02")));
        input.extend(album("Rush", None, "Moving Pictures", None));
        let albums = group(songs(input));
        assert_eq!(find(&albums, "royz"), Some(0));
        assert_eq!(find(&albums, "r"), Some(0));
        assert_eq!(find(&albums, "ru"), Some(2));
        assert_eq!(find(&albums, "tears"), Some(1));
        assert_eq!(find(&albums, "zzz"), None);

        let mut input = Vec::new();
        input.extend(album("Royz", None, "TEARS", None));
        input.extend(album("Tears for Fears", None, "Songs", None));
        let albums = group(songs(input));
        assert_eq!(
            albums[find(&albums, "tears").unwrap()].artist,
            "Tears for Fears"
        );
    }

    #[test]
    fn excludes_videos_and_pv_folders() {
        assert!(excluded("Royz/Royz [pv]/01 TEARS.mp4"));
        assert!(excluded("Royz/Royz [pv]/notes.mp3"));
        assert!(excluded("Royz/TEARS/bonus.MOV"));
        assert!(!excluded("Royz/TEARS/01 TEARS.mp3"));
        assert!(!excluded("Royz/TEARS/01 TEARS.m4a"));
        assert!(excluded("Royz/Core/._01 Revelation.mp3"));
    }

    #[test]
    fn reads_music_directory_from_config() {
        let home = Path::new("/Users/r");
        let config = "db_file \"~/.mpd/database\"\nmusic_directory     \"/Volumes/Elm_SSD/0/iTunes Media/Music\"\n";
        assert_eq!(
            parse_music_directory(config, home),
            Some(PathBuf::from("/Volumes/Elm_SSD/0/iTunes Media/Music"))
        );
        assert_eq!(
            parse_music_directory("music_directory \"~/Music\"", home),
            Some(PathBuf::from("/Users/r/Music"))
        );
        assert_eq!(parse_music_directory("port \"6600\"", home), None);
    }

    #[test]
    fn pv_paths_and_keys_match_pvplay() {
        assert_eq!(
            pv_dir("Royz/TEARS/01.mp3").as_deref(),
            Some("Royz/Royz [pv]")
        );
        assert_eq!(pv_dir("01.mp3"), None);
        assert_eq!(title_from_pv_stem("03 Song"), "Song");
        assert_eq!(title_from_pv_stem("Song 3"), "Song 3");
        assert_eq!(match_key("Half-Step 曲2"), match_key("Half Step 曲 2"));
    }

    #[test]
    fn orders_tracks_and_falls_back_to_filename() {
        let input = pairs(&[
            "directory: Royz",
            "file: Royz/A/02 b.mp3",
            "Album: A",
            "Artist: Royz",
            "Track: 2/3",
            "file: Royz/A/01 a.flac",
            "Album: A",
            "Artist: Royz",
            "Track: 1",
            "Title: Alpha",
            "duration: 200.5",
            "file: Royz/A/bonus.mp4",
            "Album: A",
            "Artist: Royz",
            "file: Royz/Royz [pv]/02 b.mp4",
            "Album: A",
            "Artist: Royz",
            "playlist: something",
            "Last-Modified: x",
        ]);
        let albums = group(songs(input));
        assert_eq!(albums.len(), 1);
        let t = &albums[0].tracks;
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].title.as_str(), t[0].number), ("Alpha", Some(1)));
        assert_eq!((t[1].title.as_str(), t[1].number), ("02 b", Some(2)));
        assert_eq!(t[0].duration, Some(200.5));
    }
}
