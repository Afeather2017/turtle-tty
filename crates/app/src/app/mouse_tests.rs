//! Drive a hidden Win32 window and observe the bytes that would go to the child.
//! The PTY is represented by a writer, so no server or clipboard is needed.

use super::*;
use std::path::PathBuf;

struct Sink(mpsc::Sender<Vec<u8>>);

impl turtle_tty_transport::Writer for Sink {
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
        let dir = std::env::temp_dir().join(format!(
            "turtle-tty-mouse-{}",
            turtle_tty_ipc::new_session_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let options = AppOptions {
            config_dir: Some(dir.clone()),
            state_dir: Some(dir.clone()),
            ..Default::default()
        };
        let mut app = App::new(&options, AppPaths::resolve(&options), 96).unwrap();
        app.config.general.copy_on_select = false;
        app.config.general.right_click = turtle_tty_config::RightClick::Menu;
        let (tx, input) = mpsc::channel();
        let mut pane = pane::new_pane(
            1,
            "test",
            &Profile::default(),
            &app.config.general,
            80,
            24,
            &app.look.theme,
            SendHwnd(0),
        );
        pane.writer = Some(Box::new(Sink(tx)));
        pane.state = PaneState::Running;
        app.pane = Some(pane);
        let window = Box::new(Window {
            app: RefCell::new(app),
            modal: Cell::new(false),
            taskbar: Cell::new(None),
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
        app.pane.as_ref().unwrap().pipe.push(bytes);
        app.drain_output(1);
    }

    fn bytes(&self) -> Vec<u8> {
        self.input.try_iter().flatten().collect()
    }

    // One-based cells as seen by the application. Row zero is above the client area.
    fn cell(&self, col: i32, row: i32) -> POINT {
        let app = self.window.app.borrow();
        let (cw, ch) = app.renderer.cell_size();
        let opts = app.renderer.options();
        POINT {
            x: opts.pad_x + (col - 1) * cw + cw / 2,
            y: opts.pad_y + (row - 1) * ch + ch / 2,
        }
    }

    fn message(&self, msg: u32, keys: usize, pt: POINT) {
        let packed = ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize;
        // SAFETY: the window and its state live on this thread for the whole test.
        unsafe {
            win::SendMessageW(self.hwnd, msg, Some(WPARAM(keys)), Some(LPARAM(packed)));
        }
    }

    fn drop_files(&self, pt: POINT, paths: &[&str]) {
        use windows::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        use windows::Win32::UI::Shell::DROPFILES;

        let header = DROPFILES {
            pFiles: size_of::<DROPFILES>() as u32,
            pt,
            fWide: true.into(),
            ..Default::default()
        };
        let names: Vec<u16> = paths
            .iter()
            .flat_map(|path| path.encode_utf16().chain([0]))
            .chain([0])
            .collect();
        // SAFETY: the allocation holds the header and double-NUL-terminated
        // UTF-16 list. WM_DROPFILES transfers ownership to the window.
        unsafe {
            let size = size_of::<DROPFILES>() + names.len() * size_of::<u16>();
            let mem = GlobalAlloc(GMEM_MOVEABLE, size).unwrap();
            let ptr = GlobalLock(mem).cast::<DROPFILES>();
            assert!(!ptr.is_null());
            ptr.write(header);
            ptr.add(1)
                .cast::<u16>()
                .copy_from_nonoverlapping(names.as_ptr(), names.len());
            let _ = GlobalUnlock(mem);
            let handle = WPARAM(mem.0 as usize);
            win::SendMessageW(self.hwnd, win::WM_DROPFILES, Some(handle), None);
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
fn open_recent_image_after_tmux_repaint_stays_local() {
    let f = Fixture::new(TMUX);
    let pt = f.cell(10, 3);
    let mut app = f.window.app.borrow_mut();
    let terminal = &mut app.pane.as_mut().unwrap().terminal;
    terminal.set_images_enabled(true);
    terminal.feed(concat!(
        "\x1b[3;10H\x1b_Ga=T,t=d,f=100,i=49408,c=4,r=2,q=2,C=1;",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC\x1b\\"
    ).as_bytes(), &mut vec![]);
    let Event::Image { id, bytes } = terminal.drain_events().pop().unwrap() else {
        panic!()
    };
    terminal
        .screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    let target = app.image_at(pt.x, pt.y).unwrap();
    assert!(app.image_at(pt.x - 100, pt.y).is_none());
    assert!(!app.viewer.busy && app.actions.is_empty());
    drop(app);
    f.message(win::WM_RBUTTONDOWN, MK_SHIFT as usize, pt);
    f.message(win::WM_RBUTTONUP, MK_SHIFT as usize, pt);
    let mut app = f.window.app.borrow_mut();
    assert!(matches!(app.actions.pop_front(), Some(Action::Menu(x, y)) if (x, y) == (pt.x, pt.y)));
    drop(app);
    f.feed(b"\x1b[2J\x1b[H");
    let mut app = f.window.app.borrow_mut();
    assert!(app.image_at(pt.x, pt.y).is_none());
    assert!(Arc::ptr_eq(&target, &app.recent_image().unwrap()));
    let shortcut = app
        .config
        .keys
        .lookup(u32::from(b'O'), true, true, false)
        .unwrap();
    app.run_shortcut(shortcut);
    let until = Instant::now() + Duration::from_secs(5);
    while app.actions.is_empty() && Instant::now() < until {
        app.handle_events();
        std::thread::yield_now();
    }
    let Some(Action::OpenImage(path)) = app.actions.pop_front() else {
        panic!("preview was not exported")
    };
    assert_eq!(path.extension().unwrap(), "png");
    let file = path.to_path_buf();
    let png = std::fs::read(&file).unwrap();
    assert_eq!(
        turtle_tty_image::decode(&png).unwrap().pixels(),
        target.pixels()
    );
    drop(path);
    assert!(!file.exists());
    assert!(f.bytes().is_empty());
}

#[test]
fn dropped_paths_are_one_paste_without_enter() {
    let f = Fixture::new(b"");
    // SAFETY: the fixture owns the window.
    let style = unsafe { GetWindowLongPtrW(f.hwnd, win::GWL_EXSTYLE) } as u32;
    assert_ne!(style & win::WS_EX_ACCEPTFILES.0, 0);
    let pt = f.cell(1, 1);
    let long = format!(r"C:\{}笔记📁.txt", r"资料\".repeat(100));
    f.drop_files(pt, &[&long]);
    assert_eq!(f.bytes(), long.as_bytes());

    f.feed(b"\x1b[?2004h");
    f.drop_files(pt, &[r"C:\新 建\图.png", r"D:\src", r"D:\a&b"]);
    assert_eq!(
        f.bytes(),
        "\x1b[200~\"C:\\新 建\\图.png\" D:\\src \"D:\\a&b\"\x1b[201~".as_bytes()
    );
}

#[test]
fn drops_on_search_bar_and_control_characters_do_not_reach_the_shell() {
    let f = Fixture::new(b"\x1b[?2004h");
    f.window.app.borrow_mut().open_search();
    let y = f.window.app.borrow().terminal_area().bottom + 5;
    f.drop_files(POINT { x: 10, y }, &[r"C:\test.txt"]);
    f.drop_files(f.cell(1, 1), &["C:\\a\r\nb", "D:\\a\x1b"]);
    assert!(f.bytes().is_empty());
}

#[test]
fn clearing_scrollback_refreshes_search_and_returns_to_the_live_screen() {
    use windows::core::w;

    let f = Fixture::new(b"");
    f.window.app.borrow_mut().open_search();
    f.feed(b"match in history\r\n");
    f.feed(&b"filler\r\n".repeat(80));
    f.feed(b"match on screen");

    // SAFETY: both search controls belong to the fixture's hidden window.
    let control = |class: PCWSTR| unsafe {
        win::FindWindowExW(Some(f.hwnd), None, class, PCWSTR::null()).unwrap()
    };
    let count = || {
        let mut buf = [0; 32];
        let len = unsafe { win::GetWindowTextW(control(w!("STATIC")), &mut buf) };
        String::from_utf16_lossy(&buf[..len as usize])
    };
    unsafe { SetWindowTextW(control(w!("EDIT")), w!("match")).unwrap() };
    assert_eq!(count(), "1 / 2");

    let mut app = f.window.app.borrow_mut();
    app.select_all();
    let screen = app.pane.as_ref().unwrap().terminal.screen();
    assert!(screen.is_scrolled_back());
    assert!(screen.selection().is_some());
    let cursor = screen.cursor();
    app.clear_scrollback();
    assert_eq!(count(), "1 / 1");
    let screen = app.pane.as_ref().unwrap().terminal.screen();
    assert_eq!(screen.history_len(), 0);
    assert!(!screen.is_scrolled_back());
    assert!(screen.selection().is_none());
    assert!(screen.text().ends_with("match on screen"));
    assert_eq!(screen.cursor(), cursor);
    assert!(f.bytes().is_empty());
}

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

    let rows = f
        .window
        .app
        .borrow()
        .pane
        .as_ref()
        .unwrap()
        .terminal
        .screen()
        .rows();
    let status = f.cell(12, rows.into());
    f.message(WM_LBUTTONDOWN, 1, status);
    f.message(WM_LBUTTONUP, 0, status);
    assert_eq!(
        f.bytes(),
        format!("\x1b[<0;12;{rows}M\x1b[<0;12;{rows}m").as_bytes()
    );

    f.wheel(f.cell(4, 1), 60, 0);
    assert!(f.bytes().is_empty());
    f.wheel(pane, 60, 0);
    f.wheel(pane, -240, 0);
    f.wheel(pane, 120, MK_SHIFT);
    assert_eq!(f.bytes(), b"\x1b[<64;65;6M\x1b[<65;65;6M\x1b[<65;65;6M");
}

#[test]
fn vim_drag_keeps_its_release_across_shift_and_client_edge() {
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
    assert!(f
        .window
        .app
        .borrow()
        .pane
        .as_ref()
        .unwrap()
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
fn classic_mouse_releases_beyond_column_223_with_raw_bytes() {
    let f = Fixture::new(b"\x1b[?1002h");
    f.window
        .app
        .borrow_mut()
        .pane
        .as_mut()
        .unwrap()
        .terminal
        .resize(300, 24);
    let pt = f.cell(223, 5);
    f.message(WM_MBUTTONDOWN, 16, pt);
    f.message(WM_MOUSEMOVE, 16, f.cell(224, 5));
    f.message(win::WM_MBUTTONUP, 0, f.cell(225, 5));
    assert_eq!(f.bytes(), b"\x1b[M!\xff%\x1b[M#\xff%");
}
