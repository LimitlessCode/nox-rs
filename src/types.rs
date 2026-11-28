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
    /// open/close the pop-out settings panel (icon pack picker)
    Settings,
    /// arm the coordinate probe: a click on the mirror becomes a `tap(x,y)`
    /// recipe line in the console instead of a touch on the phone
    Probe,
    /// start dragging the window itself
    DragStart,
    Quit,
}
