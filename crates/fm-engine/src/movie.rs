use std::time::Duration;

use crate::PreviewError;

/// What is known of a movie before it plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MovieFacts {
    /// Of the pictures that come, made to fit.
    pub width: u32,
    pub height: u32,
    /// Width and height before that.
    pub original: (u32, u32),
    /// Zero when the file does not say.
    pub length: Duration,
    pub sound: Option<SoundFormat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundFormat {
    /// How many samples a second has, for each channel.
    pub rate: u32,
    pub channels: u32,
}

/// One picture of a movie, as rows of pixels from the top: blue, green, red and 255.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub at: Duration,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// A piece of a movie, in the order in which they are needed.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Frame(Frame),
    /// The samples of all channels of one moment beside each other.
    Sound {
        at: Duration,
        samples: Vec<f32>,
    },
    End,
}

/// The parts of a movie. Taking none for a while lets the movie rest.
pub trait MovieParts: Send {
    /// Waits for the next part. The number says how many jumps were done before it: after a
    /// jump, parts from before it can still come.
    ///
    /// # Errors
    ///
    /// Fails when the file is damaged, and once the [`Jumper`] is gone.
    fn next(&mut self) -> Result<(u32, Part), PreviewError>;
}

/// Leads a movie to another place, and ends it when dropped.
pub trait Jumper: Send {
    /// Goes on at the picture before `to`.
    fn jump(&mut self, to: Duration);
}

/// An open movie.
pub struct Movie {
    pub facts: MovieFacts,
    pub parts: Box<dyn MovieParts>,
    pub jumper: Box<dyn Jumper>,
}
