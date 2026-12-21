//! Small helpers around the standard synchronisation types.

/// Locks a mutex, also after a thread panicked while holding it: the data is still usable here (every holder only
/// replaces whole values), and a panic of one worker must not take the UI thread down with it.
pub(crate) use tangram_base::lock;
