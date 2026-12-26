//! Draws the first page of a PDF being uploaded (#121), in another GramVault
//! with no window: a file made to harm can only end that one, which has
//! [`LIMIT`] and [`MEMORY`], gets the file open and not its name, and gives
//! back plain pixels.
use gramvault_app::previews::SIDE;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// The first argument of a GramVault that draws the PDF on its input.
pub const DRAW: &str = "--draw-pdf";
/// Less than an upload waits for a picture: when it goes on, nothing holds
/// its file any more.
const LIMIT: Duration = Duration::from_secs(4);
/// What drawing may take; the pages of the file itself do not count.
const MEMORY: isize = 512 << 20;
/// For files that nest their parts deeply.
const STACK: usize = 32 << 20;

/// A page as red, green and blue, from the top.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Page {
    fn bytes(&self) -> Vec<u8> {
        [
            &self.width.to_le_bytes()[..],
            &self.height.to_le_bytes(),
            &self.rgb,
        ]
        .concat()
    }

    /// None unless the pixels are exactly as many as the size says.
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (width, rest) = bytes.split_first_chunk()?;
        let (height, rgb) = rest.split_first_chunk()?;
        let (width, height) = (u32::from_le_bytes(*width), u32::from_le_bytes(*height));
        let fits = |side| (1..=SIDE).contains(&side);
        (fits(width) && fits(height) && rgb.len() == (width * height * 3) as usize).then(|| Self {
            width,
            height,
            rgb: rgb.to_vec(),
        })
    }
}

/// None for a file that is not a PDF, is damaged, has a password or goes past
/// a limit.
pub fn first_page(file: &Path) -> Option<Page> {
    // Also after an update has replaced the file of the running program.
    #[cfg(target_os = "linux")]
    let program = std::path::PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let program = std::env::current_exe().ok()?;
    drawn_by(&program, file)
}

pub fn drawn_by(program: &Path, file: &Path) -> Option<Page> {
    let end = Instant::now() + LIMIT;
    let mut command = Command::new(program);
    command
        .arg(DRAW)
        .stdin(File::open(file).ok()?)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    let mut child = command.spawn().ok()?;
    // Its input is closed here too: nothing else keeps the file open.
    drop(command);
    let (send, receive) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        // Without a thread nothing is received, and the picture is given up.
        let _ = std::thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            let most = u64::from(SIDE * SIDE * 3 + 8);
            let read = output.take(most + 1).read_to_end(&mut bytes);
            let _ = send.send(read.is_ok().then_some(bytes));
        });
    }
    let bytes = receive.recv_timeout(end.saturating_duration_since(Instant::now()));
    let _ = child.kill();
    let _ = child.wait();
    Page::from_bytes(&bytes.ok()??)
}

/// The whole life of a GramVault started with [`DRAW`]. It ends by itself at
/// the limit, also when the one that started it is gone.
pub fn draw_and_exit() -> ! {
    #[cfg(windows)]
    {
        use windows::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        // SAFETY: only sets a flag of this process: no message on a crash.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    }
    // No copy of the memory is written to disk on a crash.
    #[cfg(target_os = "linux")]
    // SAFETY: only sets a flag of this process.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0)
    };
    CAPPED.store(true, Ordering::Relaxed);
    let (send, receive) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || send.send(draw_input()));
    let done = matches!(receive.recv_timeout(LIMIT), Ok(Some(())));
    end(i32::from(!done))
}

/// Ends this process at once, without what the libraries do at exit.
fn end(code: i32) -> ! {
    #[cfg(target_os = "linux")]
    // SAFETY: it takes nothing and does not return.
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(code)
}

fn draw_input() -> Option<()> {
    #[cfg(windows)]
    let input = {
        use std::os::windows::io::AsHandle;
        std::io::stdin().as_handle().try_clone_to_owned().ok()?
    };
    #[cfg(unix)]
    let input = {
        use std::os::fd::AsFd;
        std::io::stdin().as_fd().try_clone_to_owned().ok()?
    };
    // SAFETY: read only, and the staged copy is GramVault's own: nothing
    // changes it.
    let file = unsafe { memmap2::Mmap::map(&File::from(input)) }.ok()?;
    let page = draw(file)?;
    let mut output = std::io::stdout();
    output.write_all(&page.bytes()).ok()?;
    output.flush().ok()
}

/// Reads of the file only what the first page needs, however large it is.
fn draw(file: impl AsRef<[u8]> + Send + Sync + 'static) -> Option<Page> {
    let pdf = Pdf::new(Arc::new(file)).ok()?;
    let page = pdf.pages().first()?;
    let (width, height) = page.render_dimensions();
    let scale = SIDE as f32 / width.max(height);
    // A page that is only a line, or has no size, has nothing to show.
    if !scale.is_finite() || width.min(height) * scale < 1.0 {
        return None;
    }
    let cache = RenderCache::new();
    let drawn = render(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    Some(Page {
        width: drawn.width().into(),
        height: drawn.height().into(),
        // Nothing is clear over white.
        rgb: drawn
            .data()
            .iter()
            .flat_map(|pixel| [pixel.r, pixel.g, pixel.b])
            .collect(),
    })
}

/// The system's allocator, which ends a process that draws past [`MEMORY`].
/// Everywhere else it only looks at a flag.
struct Capped;

#[global_allocator]
static ALLOCATOR: Capped = Capped;
static CAPPED: AtomicBool = AtomicBool::new(false);
static USED: AtomicIsize = AtomicIsize::new(0);

fn count(change: isize) {
    if CAPPED.load(Ordering::Relaxed)
        && USED
            .fetch_add(change, Ordering::Relaxed)
            .saturating_add(change)
            > MEMORY
    {
        end(1);
    }
}

// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size as isize - layout.size() as isize);
        unsafe { System.realloc(at, layout, size) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(at, layout) }
    }
}
