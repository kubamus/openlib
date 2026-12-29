//! Timings on large libraries, in one program so that `cargo test` links only one more.
//! Run by hand: `cargo test --release --test timing -- --ignored --nocapture --test-threads=1`

mod energy;
mod suggest;
mod vibes;
