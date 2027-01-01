//! Reads and writes the tags of a file from the command line, to compare them with what other programs see.
//!
//! ```text
//! tags show a.mp3
//! tags set a.mp3 title=... "artist=One|Two" album= picture=cover.jpg lyrics=...
//! tags time a.mp3 200
//! ```

use std::{env, fs, path::Path, process::ExitCode, time::Instant};

use bex_tags::{Error, Picture, Result, Tags, read, write};

fn set(tags: &mut Tags, field: &str, value: &str) -> Result<()> {
    let text = Some(value.to_owned()).filter(|value| !value.is_empty());
    let number = value.parse().ok();
    let names = value.split('|').map(str::to_owned).collect();
    match field {
        "title" => tags.title = text,
        "artist" => tags.artists = names,
        "album" => tags.album = text,
        "album_artist" => tags.album_artists = names,
        "track" => tags.track = number,
        "track_total" => tags.track_total = number,
        "disc" => tags.disc = number,
        "disc_total" => tags.disc_total = number,
        "year" => tags.year = text,
        "genre" => tags.genre = text,
        "composer" => tags.composer = text,
        "comment" => tags.comment = text,
        "lyrics" => tags.lyrics = text,
        "picture" => {
            tags.picture = match text {
                Some(path) => Picture::new(fs::read(path)?),
                None => None,
            }
        }
        _ => return Err(Error::other(format!("no field {field}"))),
    }
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["show", path] => println!("{:#?}", read(Path::new(path))?),
        ["set", path, ref fields @ ..] => {
            let path = Path::new(path);
            let mut tags = read(path)?.tags;
            for field in fields {
                let (field, value) = field.split_once('=').unwrap_or((field, ""));
                set(&mut tags, field, value)?;
            }
            let started = Instant::now();
            write(path, &tags)?;
            println!("saved in {:?}", started.elapsed());
        }
        ["time", path, count] => {
            let count = count.parse().unwrap_or(100);
            let mut times = Vec::with_capacity(count);
            for _ in 0..count {
                let started = Instant::now();
                read(Path::new(path))?;
                times.push(started.elapsed());
            }
            let first = times.first().copied();
            times.sort();
            let middle = times.get(times.len() / 2).copied();
            println!(
                "first {first:?}, middle {middle:?}, slowest {:?}",
                times.last()
            );
        }
        _ => return Err(Error::other("show, set or time, see the top of tags.rs")),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
