use std::io;

/// A display, whatever its controller is and however it is connected.
pub trait Display {
    /// How its picture is stored, such as [`crate::Mono`].
    type Picture;

    /// Shows this picture. A display that keeps the last one gets only what is different.
    ///
    /// After an error the next call begins again with a display that knows nothing, as if it had been without power.
    fn show(&mut self, picture: &Self::Picture) -> io::Result<()>;

    /// Really turns the display on or off. While it is off it can still get a picture, for the moment when it is on again. New displays
    /// are off.
    fn power(&mut self, on: bool) -> io::Result<()>;

    /// The brightness, from 0 to 255. 0 can still be visible.
    fn contrast(&mut self, level: u8) -> io::Result<()>;
}

/// How the bytes come to a controller. Drivers do not know whether that is I2C or something else.
pub trait Connection {
    fn command(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn data(&mut self, bytes: &[u8]) -> io::Result<()>;
}
