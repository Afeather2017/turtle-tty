//! Drive a hidden Win32 window and observe the bytes that would go to SSH.
//! The PTY is represented by a writer, so no server or clipboard is needed.

use super::*;
use std::path::PathBuf;

struct Sink(mpsc::Sender<Vec<u8>>);

impl putty_transport::Writer for Sink {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.send(bytes.to_vec()).unwrap();
        Ok(())
    }
}

struct Fixture {
    window: Box<Window>,
    hwnd: HWND,
    input: mpsc::Receiver<Vec<u8>>,
    dir: PathBuf,
}

impl Fixture {
    fn new(modes: &[u8]) -> Self {
        let dir = std::env::temp_dir().join(format!("putty-mouse-{}", putty_ipc::new_session_id()));
        std::fs::create_dir(&dir).unwrap();
        let options = AppOptions {
            config_dir: Some(dir.clone()),
            state_dir: Some(dir.clone()),
            ..Default::default()
        };
        let mut app = App::new(&options, AppPaths::resolve(&options), 96).unwrap();
        app.config.general.copy_on_select = false;
        app.config.general.right_click = putty_config::RightClick::Menu;
        let (tx, input) = mpsc::channel();
        let mut tab = tab::new_tab(
            1,
            "test",
            &Profile::default(),
            &app.config.general,
            80,
            24,
            &app.look.theme,
            SendHwnd(0),
        );
        tab.writer = Some(Box::new(Sink(tx)));
        tab.state = TabState::Running;
        app.tabs.push(tab);
        let window = Box::new(Window {
            app: RefCell::new(app),
            modal: Cell::new(false),
        });
        let hwnd = App::create_window(&window, "mouse test").unwrap();
        let fixture = Self {
            window,
            hwnd,
            input,
            dir,
        };
        fixture.feed(modes);
        fixture
    }

    fn feed(&self, bytes: &[u8]) {
        let mut app = self.window.app.borrow_mut();
        app.tabs[0].pipe.push(bytes);
        app.drain_output(1);
    }

    fn bytes(&self) -> Vec<u8> {
        self.input.try_iter().flatten().collect()
    }

    // One-based cells as seen by the application. Row zero is over the strip.
    fn cell(&self, col: i32, row: i32) -> POINT {
        let app = self.window.app.borrow();
        let (cw, ch) = app.renderer.cell_size();
        let opts = app.renderer.options();
        POINT {
            x: opts.pad_x + (col - 1) * cw + cw / 2,
            y: app.strip_height() + opts.pad_y + (row - 1) * ch + ch / 2,
        }
    }

    fn message(&self, msg: u32, keys: usize, pt: POINT) {
        let packed = ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize;
        // SAFETY: the window and its state live on this thread for the whole test.
        unsafe {
            win::SendMessageW(self.hwnd, msg, Some(WPARAM(keys)), Some(LPARAM(packed)));
        }
    }

    fn wheel(&self, mut pt: POINT, delta: i16, keys: u32) {
        // SAFETY: WM_MOUSEWHEEL uniquely carries screen coordinates.
        assert!(unsafe { ClientToScreen(self.hwnd, &mut pt) }.as_bool());
        self.message(
            win::WM_MOUSEWHEEL,
            ((delta as u16 as usize) << 16) | keys as usize,
            pt,
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // SAFETY: destroy the HWND before dropping the Window referenced by its wndproc.
        unsafe {
            DestroyWindow(self.hwnd).unwrap();
        }
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

const TMUX: &[u8] =
    b"\x1b[?1049h\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006h\x1b[?1000h\x1b[?1002h";

#[test]
fn tmux_pane_status_and_scrollback() {
    let f = Fixture::new(TMUX);
    let pane = f.cell(65, 6);
    f.message(WM_LBUTTONDOWN, 1, pane);
    f.message(
        WM_MOUSEMOVE,
        1,
        POINT {
            x: pane.x + 1,
            ..pane
        },
    );
    f.message(WM_LBUTTONUP, 0, pane);
    assert_eq!(f.bytes(), b"\x1b[<0;65;6M\x1b[<0;65;6m");

    let rows = f.window.app.borrow().tabs[0].terminal.screen().rows();
    let status = f.cell(12, rows.into());
    f.message(WM_LBUTTONDOWN, 1, status);
    f.message(WM_LBUTTONUP, 0, status);
    assert_eq!(
        f.bytes(),
        format!("\x1b[<0;12;{rows}M\x1b[<0;12;{rows}m").as_bytes()
    );

    f.wheel(f.cell(4, 0), 60, 0);
    f.wheel(pane, 60, 0);
    assert!(f.bytes().is_empty());
    f.wheel(pane, 60, 0);
    f.wheel(pane, -240, 0);
    f.wheel(pane, 120, MK_SHIFT);
    assert_eq!(f.bytes(), b"\x1b[<64;65;6M\x1b[<65;65;6M\x1b[<65;65;6M");
}

#[test]
fn vim_drag_keeps_its_release_across_shift_and_the_strip() {
    let f = Fixture::new(b"\x1b[?1006;1000h\x1b[?1002h");
    let start = f.cell(10, 5);
    let end = f.cell(14, 6);
    f.message(WM_LBUTTONDOWN, 1, start);
    f.message(WM_MOUSEMOVE, 1, end);
    f.message(WM_MOUSEMOVE, 1, end);
    f.message(WM_LBUTTONUP, MK_SHIFT as usize, f.cell(14, 0));
    assert_eq!(f.bytes(), b"\x1b[<0;10;5M\x1b[<32;14;6M\x1b[<0;14;1m");

    f.message(WM_LBUTTONDOWN, 1 | MK_SHIFT as usize, start);
    f.message(WM_MOUSEMOVE, 1, end);
    f.message(WM_LBUTTONUP, 0, end);
    assert!(f.bytes().is_empty());
    assert!(f.window.app.borrow().tabs[0]
        .terminal
        .screen()
        .selection()
        .is_some());
}

#[test]
fn capture_loss_and_mode_reset_cannot_paste_or_send_an_orphan_release() {
    let f = Fixture::new(TMUX);
    let pt = f.cell(3, 9);
    f.message(win::WM_RBUTTONDOWN, 2, pt);
    f.message(win::WM_CANCELMODE, 0, POINT::default());
    f.message(WM_RBUTTONUP, 0, pt);
    assert_eq!(f.bytes(), b"\x1b[<2;3;9M\x1b[<2;3;9m");
    f.message(win::WM_RBUTTONDBLCLK, 2, pt);
    f.feed(b"\x1b[?1002l\x1b[?1006l");
    f.message(WM_RBUTTONUP, 0, pt);
    assert_eq!(f.bytes(), b"\x1b[<2;3;9M");
    assert!(f.window.app.borrow().actions.is_empty());

    // Without mouse tracking the alternate screen gets arrow keys again.
    f.wheel(pt, 120, 0);
    assert_eq!(f.bytes(), b"\x1b[A");
}

#[test]
fn switching_tabs_releases_the_old_pane_and_discards_partial_scroll() {
    let f = Fixture::new(TMUX);
    let pt = f.cell(9, 4);
    f.wheel(pt, 60, 0);
    f.message(WM_LBUTTONDOWN, 1, pt);
    // SAFETY: capture is thread-local and the fixture owns this HWND.
    assert_eq!(unsafe { GetCapture() }, f.hwnd);
    let (tx, other) = mpsc::channel();
    {
        let mut app = f.window.app.borrow_mut();
        let mut tab = tab::new_tab(
            2,
            "second",
            &Profile::default(),
            &app.config.general,
            80,
            24,
            &app.look.theme,
            app.send_hwnd,
        );
        tab.writer = Some(Box::new(Sink(tx)));
        tab.state = TabState::Running;
        tab.terminal.feed(TMUX, &mut Vec::new());
        app.tabs.push(tab);
        app.activate(1);
    }
    assert_eq!(f.bytes(), b"\x1b[<0;9;4M\x1b[<0;9;4m");
    f.message(WM_MOUSEMOVE, 1, pt);
    f.message(WM_LBUTTONUP, 0, pt);
    f.wheel(pt, 60, 0);
    assert!(other.try_recv().is_err());
    f.wheel(pt, 60, 0);
    assert_eq!(other.try_recv().unwrap(), b"\x1b[<64;9;4M");
}

#[test]
fn classic_mouse_releases_beyond_column_223_with_raw_bytes() {
    let f = Fixture::new(b"\x1b[?1002h");
    f.window.app.borrow_mut().tabs[0].terminal.resize(300, 24);
    let pt = f.cell(223, 5);
    f.message(WM_MBUTTONDOWN, 16, pt);
    f.message(WM_MOUSEMOVE, 16, f.cell(224, 5));
    f.message(win::WM_MBUTTONUP, 0, f.cell(225, 5));
    assert_eq!(f.bytes(), b"\x1b[M!\xff%\x1b[M#\xff%");
}
