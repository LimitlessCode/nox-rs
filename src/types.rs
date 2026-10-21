//! Shared types. FROZEN INTERFACE: every module codes against these names.
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}+{}+{}", self.w, self.h, self.x, self.y)
    }
}

/// One row in the send tray.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemState {
    Queued,
    Sending,
    Sent,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub name: String,
    /// content:// uri once the file is indexed on the phone
    pub uri: Option<String>,
    pub state: ItemState,
    pub note: String,
}

impl Item {
    pub fn new(path: &str) -> Self {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string());
        Item {
            path: path.to_string(),
            name,
            uri: None,
            state: ItemState::Queued,
            note: String::new(),
        }
    }
}

/// What the user did. ui::hit returns one of these; main executes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    None,
    /// toggle mirror decode (start/stop scrcpy)
    Mirror,
    TypeInput,
    Rotate,
    ScreenOff,
    Home,
    Back,
    Recents,
    VolUp,
    VolDown,
    Mute,
    Power,
    Transfers,
    PickFiles,
    ArmIg,
    ClearDone,
    /// open/close the pop-out settings panel (icon pack picker)
    Settings,
    /// arm the coordinate probe: a click on the mirror becomes a `tap(x,y)`
    /// recipe line in the console instead of a touch on the phone
    Probe,
    /// open/close the pop-out Instagram carousel panel (`ig-carousel` feature)
    IgPost,
    /// start dragging the window itself
    DragStart,
    ShareRow(usize),
    RemoveRow(usize),
    Quit,
}

/// Messages from the transfer/queue workers to the UI thread.
#[derive(Clone, Debug)]
pub enum Msg {
    Queued(usize),
    Sending(usize),
    Indexed(usize, String),
    Done(usize, String),
    Failed(usize, String),
    Log(String),
}
