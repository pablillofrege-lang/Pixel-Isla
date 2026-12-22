//! Mark of the keys Pixel Isla itself simulates.
//!
//! Every `SendInput` of ours carries [`OWN_INPUT_TAG`] in `dwExtraInfo`. The
//! keyboard hook ignores injected keys; in its test mode (keys simulated by a
//! test program count as real ones) the tag is what still tells ours apart.

/// Arbitrary and unlikely to collide: `PISL` in ASCII.
pub const OWN_INPUT_TAG: usize = 0x5049_534C;
