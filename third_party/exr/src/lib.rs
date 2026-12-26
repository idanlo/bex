//! Stands in for the crate `exr`, which reads and writes OpenEXR pictures. See README.md.
//!
//! Only the names that `image` 0.25.10 uses in `codecs/openexr.rs` are here, so that it compiles. No picture can ever be
//! opened: [`block::read`] always fails, and everything behind it takes a [`Never`], which doesn't exist.

use std::{fmt, marker::PhantomData, ops::Sub};

/// There is no value of this type, so code that needs one is never run, and the compiler leaves it out.
#[derive(Clone, Copy, Debug)]
pub enum Never {}

#[derive(Debug)]
pub struct Error;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this program has no support for OpenEXR")
    }
}

impl std::error::Error for Error {}

pub mod prelude {
    pub use crate::{read, Error, Image, SpecificChannels, Text, Vec2};
}

pub mod meta {
    pub mod header {
        pub use crate::Header;
    }
}

pub mod block {
    use crate::{Error, MetaData, Never};
    use std::marker::PhantomData;

    pub mod reader {
        pub use super::Reader;
    }

    #[derive(Debug)]
    pub struct Reader<R>(Never, PhantomData<R>);

    impl<R> Reader<R> {
        pub fn headers(&self) -> &[crate::Header] {
            match self.0 {}
        }
        pub fn meta_data(&self) -> &MetaData {
            match self.0 {}
        }
    }

    pub fn read<R>(_source: R, _pedantic: bool) -> Result<Reader<R>, Error> {
        Err(Error)
    }
}

#[derive(Debug)]
pub struct MetaData {
    pub headers: Vec<Header>,
}

#[derive(Debug)]
pub struct Header {
    pub channels: Channels,
    pub deep: bool,
    pub chunk_count: usize,
    pub shared_attributes: Shared,
    pub own_attributes: Own,
    _never: Never,
}

#[derive(Debug)]
pub struct Channels(Never);

impl Channels {
    pub fn find_index_of_channel(&self, _name: &Text) -> Option<usize> {
        match self.0 {}
    }
}

#[derive(Debug)]
pub struct Shared {
    pub display_window: Window,
}

#[derive(Debug)]
pub struct Own {
    pub layer_position: Vec2<i32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Window {
    pub position: Vec2<i32>,
    pub size: Vec2<usize>,
}

#[derive(Debug)]
pub struct Text;

impl From<&str> for Text {
    fn from(_: &str) -> Self {
        Self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Vec2<T>(pub T, pub T);

impl<T: Copy> Vec2<T> {
    pub fn x(self) -> T {
        self.0
    }
    pub fn y(self) -> T {
        self.1
    }
    pub fn width(self) -> T {
        self.0
    }
    pub fn height(self) -> T {
        self.1
    }
}

impl Vec2<usize> {
    pub fn area(self) -> usize {
        self.0 * self.1
    }
    pub fn to_i32(self) -> Vec2<i32> {
        Vec2(self.0 as i32, self.1 as i32)
    }
    pub fn flat_index_for_size(self, size: Self) -> usize {
        self.1 * size.0 + self.0
    }
}

impl Vec2<i32> {
    pub fn to_usize(self, _what: &str) -> Result<Vec2<usize>, Error> {
        match (usize::try_from(self.0), usize::try_from(self.1)) {
            (Ok(x), Ok(y)) => Ok(Vec2(x, y)),
            _ => Err(Error),
        }
    }
}

impl std::ops::Add for Vec2<i32> {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0, self.1 + other.1)
    }
}

impl Sub for Vec2<i32> {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0, self.1 - other.1)
    }
}

// Reading: read().no_deep_data().largest_resolution_level().rgba_channels(..).first_valid_layer().all_attributes()
pub struct Read;

pub fn read() -> Read {
    Read
}

impl Read {
    pub fn no_deep_data(self) -> Self {
        self
    }
    pub fn largest_resolution_level(self) -> Self {
        self
    }
    pub fn rgba_channels<P, C, S>(self, _create: C, _set: S) -> ReadPixels<P>
    where
        C: Fn(Vec2<usize>, &Never) -> P,
        S: Fn(&mut P, Vec2<usize>, (f32, f32, f32, f32)),
    {
        ReadPixels(PhantomData)
    }
}

pub struct ReadPixels<P>(PhantomData<P>);

impl<P> ReadPixels<P> {
    pub fn first_valid_layer(self) -> Self {
        self
    }
    pub fn all_attributes(self) -> Self {
        self
    }
    pub fn from_chunks<R>(self, _reader: block::Reader<R>) -> Result<Picture<P>, Error> {
        Err(Error)
    }
}

pub struct Picture<P> {
    pub layer_data: Layer<P>,
}

pub struct Layer<P> {
    pub channel_data: Pixels<P>,
}

pub struct Pixels<P> {
    pub pixels: P,
}

// Writing: Image::from_channels(size, SpecificChannels::rgb(..)).write().to_buffered(..)
pub struct Image;

impl Image {
    pub fn from_channels(_size: (usize, usize), _channels: SpecificChannels) -> Self {
        Self
    }
    pub fn write(self) -> Self {
        self
    }
    pub fn to_buffered<W>(self, _to: W) -> Result<(), Error> {
        Err(Error)
    }
}

pub struct SpecificChannels;

impl SpecificChannels {
    pub fn rgb<F: Fn(Vec2<usize>) -> (f32, f32, f32)>(_pixel: F) -> Self {
        Self
    }
    pub fn rgba<F: Fn(Vec2<usize>) -> (f32, f32, f32, f32)>(_pixel: F) -> Self {
        Self
    }
}
