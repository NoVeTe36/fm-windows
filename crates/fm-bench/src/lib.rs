//! Measures another process from the outside: memory, CPU, sockets and frame intervals.

#[cfg(windows)]
pub mod process;
pub mod report;
pub mod stats;
