// The table of `tt` command lines: what the local `tt` (the program, `--tt` mode) and the
// remote `tt` (the helper) make of the same arguments. Included with `include!` by the tests of
// `tangram_proto::tt_cli`, `tangram-helper` (`tt`) and the app (`ipc`), so all three check the same rows.
//
// Columns: arguments after `tt`, standard input is a pipe, result (the same locally and remotely). Results in a neutral
// notation:
//   help | version | open view <path> | open edit <path> | stream pipe | stream cmd <a|b|c>
//   panel system | panel processes
//   usage hint | usage unknown <command> | usage missing-path <view|edit> | usage one-path <view|edit>
//   switch <sudo|su> <user> | usage switch
//   usage missing-command | usage no-args <name as typed>
//
#[allow(dead_code)]
const TT_TABLE: &[(&[&str], bool, &str)] = &[
    // Help and version: only as the first argument, anything after it is ignored.
    (&[], false, "help"),
    (&["help"], false, "help"),
    (&["-h"], false, "help"),
    (&["--help"], false, "help"),
    (&["-?"], false, "help"),
    (&["/?"], false, "help"),
    (&["help", "view"], false, "help"),
    (&["--help", "x", "y"], false, "help"),
    (&["--version"], false, "version"),
    (&["-V"], false, "version"),
    (&["--version", "x"], false, "version"),
    // view / edit with a path.
    (&["view", "/x"], false, "open view /x"),
    (&["view", "."], false, "open view ."),
    (&["edit", "a b"], false, "open edit a b"),
    (&["view", "--version"], false, "open view --version"),
    (&["view", "monitor"], false, "open view monitor"),
    (&["view", "-"], false, "open view -"),
    (&["view", "x.log"], true, "open view x.log"),
    (&["edit", "--"], false, "open edit --"),
    // Missing or too many paths.
    (&["view"], false, "usage missing-path view"),
    (&["edit"], false, "usage missing-path edit"),
    (&["edit"], true, "usage missing-path edit"),
    (&["view", ""], false, "usage missing-path view"),
    (&["edit", "  "], false, "usage missing-path edit"),
    (&["view", "a", "b"], false, "usage one-path view"),
    (&["edit", "a", "b"], false, "usage one-path edit"),
    (&["edit", "--", "ls"], false, "usage one-path edit"),
    // Help after a command: the short usage.
    (&["view", "-h"], false, "usage hint"),
    (&["view", "--help"], false, "usage hint"),
    (&["view", "-?"], false, "usage hint"),
    (&["edit", "help"], false, "usage hint"),
    (&["view", "/?"], false, "usage hint"),
    (&["edit", "/?"], false, "usage hint"),
    (&["view", "-h", "x"], false, "usage one-path view"),
    // Output streams.
    (&["view"], true, "stream pipe"),
    (&["view", "--"], false, "usage missing-command"),
    (&["view", "--"], true, "usage missing-command"),
    (&["view", "--", "sh", "-c", "x"], false, "stream cmd sh|-c|x"),
    (&["view", "--", "-h"], false, "stream cmd -h"),
    (&["view", "--", "--"], true, "stream cmd --"),
    // Panels.
    (&["monitor"], false, "panel system"),
    (&["mon"], false, "panel system"),
    (&["procs"], false, "panel processes"),
    (&["ps"], false, "panel processes"),
    (&["monitor"], true, "panel system"),
    (&["monitor", "-h"], false, "usage hint"),
    (&["procs", "--help"], false, "usage hint"),
    (&["ps", "-?"], false, "usage hint"),
    (&["mon", "/?"], false, "usage hint"),
    (&["ps", "/?"], false, "usage hint"),
    (&["procs", "/?"], false, "usage hint"),
    (&["view", "./?"], false, "open view ./?"),
    (&["view", "--", "/?"], false, "stream cmd /?"),
    (&["monitor", "x"], false, "usage no-args monitor"),
    (&["mon", "x"], false, "usage no-args mon"),
    (&["procs", "x"], false, "usage no-args procs"),
    (&["ps", "x"], false, "usage no-args ps"),
    (&["monitor", "--"], false, "usage no-args monitor"),
    (&["monitor", "-h", "x"], false, "usage no-args monitor"),
    // Another user.
    (&["sudo"], false, "switch sudo root"),
    (&["sudo", "-u", "oracle"], false, "switch sudo oracle"),
    (&["su"], false, "switch su root"),
    (&["su", "oracle"], false, "switch su oracle"),
    (&["sudo", "oracle"], false, "usage switch"),
    (&["sudo", "-u"], false, "usage switch"),
    (&["sudo", "-u", ""], false, "usage switch"),
    (&["sudo", "-u", "-i"], false, "usage switch"),
    (&["sudo", "-u", "oracle", "id"], false, "usage switch"),
    (&["sudo", "-h"], false, "usage switch"),
    (&["su", "-"], false, "usage switch"),
    (&["su", "help"], false, "usage switch"),
    (&["su", "oracle", "-c"], false, "usage switch"),
    // Unknown commands (also the start switches of the program, which are no `tt` commands).
    (&["foo"], false, "usage unknown foo"),
    (&["VIEW"], false, "usage unknown VIEW"),
    (&["--open-view", "C:\\"], false, "usage unknown --open-view"),
    (&["--open-monitor"], false, "usage unknown --open-monitor"),
    (&["--tt"], false, "usage unknown --tt"),
    (&[""], false, "usage unknown "),
];
