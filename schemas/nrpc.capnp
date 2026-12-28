@0xe1cbad6bb14d94da;

enum Role {
  ui @0;
  core @1;
  terminal @2;
  language @3;
}

enum Compression {
  none @0;
}

struct Version {
  major @0 :UInt16;
  minor @1 :UInt16;
}

struct Hello {
  supportedVersions @0 :List(Version);
  role @1 :Role;
  maxPayload @2 :UInt32;
  compression @3 :Compression;
}

struct HelloAck {
  selectedVersion @0 :Version;
  role @1 :Role;
  maxPayload @2 :UInt32;
  compression @3 :Compression;
}

enum ErrorCode {
  incompatibleMajor @0;
  malformedRequest @1;
  unknownMethod @2;
  invalidArgument @3;
  internal @4;
}

struct Error {
  code @0 :ErrorCode;
  message @1 :Text;
}

struct EditRequest {
  traceId @0 :UInt64;
  expectedVersion @1 :UInt64;
  charOffset @2 :UInt64;
  text @3 :Text;
  dispatchNs @4 :UInt64;
}

struct ViewportSnapshot {
  traceId @0 :UInt64;
  version @1 :UInt64;
  text @2 :Text;
  coreReceivedNs @3 :UInt64;
  versionIncrementNs @4 :UInt64;
  viewportEmitNs @5 :UInt64;
}

struct Heartbeat {
  sequence @0 :UInt64;
}

# NRPC 1.1 (ADR-0025).

enum KeyCode {
  text @0;
  enter @1;
  tab @2;
  backspace @3;
  delete @4;
  escape @5;
  left @6;
  right @7;
  up @8;
  down @9;
  home @10;
  end @11;
  pageUp @12;
  pageDown @13;
}

struct ViewSize {
  rows @0 :UInt16;
  columns @1 :UInt16;
}

struct KeyRequest {
  traceId @0 :UInt64;
  size @1 :ViewSize;
  code @2 :KeyCode;
  text @3 :Text;
  ctrl @4 :Bool;
}

struct ViewRequest {
  traceId @0 :UInt64;
  size @1 :ViewSize;
  close @2 :Bool;
}

struct OpenRequest {
  traceId @0 :UInt64;
  size @1 :ViewSize;
  path @2 :Text;
}

enum Mode {
  normal @0;
  insert @1;
  visual @2;
  visualLine @3;
  command @4;
  terminal @5;
}

struct Span {
  row @0 :UInt16;
  start @1 :UInt16;
  end @2 :UInt16;
}

enum Style {
  attribute @0;
  comment @1;
  constant @2;
  function @3;
  keyword @4;
  property @5;
  string @6;
  type @7;
}

struct StyledSpan {
  span @0 :Span;
  style @1 :Style;
}

# Colors are 0xFFRRGGBB, and 0 is the default color.
struct ColoredSpan {
  span @0 :Span;
  foreground @1 :UInt32;
  background @2 :UInt32;
}

struct Pane {
  row @0 :UInt16;
  column @1 :UInt16;
  columns @2 :UInt16;
  header @3 :Text;
  activeTab @4 :Span;
  lines @5 :List(Text);
  cursors @6 :List(Span);
  selections @7 :List(Span);
  rows @8 :UInt16;
  styles @9 :List(StyledSpan);
  colors @10 :List(ColoredSpan);
}

struct EditorView {
  traceId @0 :UInt64;
  version @1 :UInt64;
  panes @2 :List(Pane);
  mode @3 :Mode;
  title @4 :Text;
  dirty @5 :Bool;
  message @6 :Text;
  commandLine @7 :Text;
  line @8 :UInt64;
  column @9 :UInt64;
  exit @10 :Bool;
  refreshMs @11 :UInt16;
}

# NRPC 1.2 (ADR-0031). Offsets count characters.

struct TextEdit {
  start @0 :UInt64;
  end @1 :UInt64;
  text @2 :Text;
}

struct LanguageCommand {
  document @0 :UInt64;
  version @1 :UInt64;
  union {
    open :group {
      path @2 :Text;
      text @3 :Text;
    }
    change @4 :List(TextEdit);
    save @5 :Void;
    close @6 :Void;
    ask :group {
      id @7 :UInt64;
      question @8 :Question;
      offset @9 :UInt64;
      # The new name when the question is `rename`.
      text @11 :Text;
    }
    # The number of a question whose answer nobody waits for any more.
    cancel @10 :UInt64;
  }
}

enum Question {
  definition @0;
  references @1;
  hover @2;
  rename @3;
  format @4;
  complete @5;
}

struct LanguageRequest {
  commands @0 :List(LanguageCommand);
}

enum Severity {
  error @0;
  warning @1;
  information @2;
  hint @3;
}

struct Diagnostic {
  start @0 :UInt64;
  end @1 :UInt64;
  line @2 :UInt64;
  column @3 :UInt64;
  severity @4 :Severity;
  message @5 :Text;
}

struct Place {
  path @0 :Text;
  line @1 :UInt64;
  column @2 :UInt64;
  # The line itself.
  text @3 :Text;
}

# Changes for a file that is not open are for its content on the disk, and `version` is 0.
struct FileEdit {
  path @0 :Text;
  version @1 :UInt64;
  # Characters of the text before the edits, which come last place first.
  length @2 :UInt64;
  edits @3 :List(TextEdit);
}

struct Completion {
  label @0 :Text;
  detail @1 :Text;
  # What the typed text is compared with.
  filter @2 :Text;
  # Replaces the typed text.
  edit @3 :TextEdit;
  # Changes elsewhere, the last place first.
  others @4 :List(TextEdit);
}

struct LanguageEvent {
  union {
    diagnostics :group {
      path @0 :Text;
      # The version of the open document, or 0 for the file on the disk.
      version @1 :UInt64;
      list @2 :List(Diagnostic);
    }
    server :group {
      name @3 :Text;
      state @4 :ServerState;
      reason @5 :Text;
    }
    places :group {
      id @6 :UInt64;
      places @7 :List(Place);
    }
    text :group {
      id @8 :UInt64;
      text @9 :Text;
    }
    failure :group {
      id @10 :UInt64;
      reason @11 :Text;
    }
    edits :group {
      id @12 :UInt64;
      files @13 :List(FileEdit);
    }
    completions :group {
      id @14 :UInt64;
      # More typing can bring items that are not here.
      incomplete @15 :Bool;
      items @16 :List(Completion);
    }
  }
}

enum ServerState {
  ready @0;
  restarting @1;
  off @2;
}

struct LanguageReply {
  events @0 :List(LanguageEvent);
}
