//! Makes the small picture of a file being uploaded (#121). The first page of
//! a PDF is drawn in the same way everywhere (`pdf.rs`). For the rest Windows
//! has its own maker, the one of File Explorer, asked to keep nothing; on
//! Linux GTK's image library reads the photos, and films have none yet.
use crate::pdf::{self, Page};
use gramvault_app::previews::{Picture, SIDE, is_pdf};
use std::path::Path;

/// None for a file this system cannot read: it is uploaded without.
pub fn make(file: &Path) -> Option<Picture> {
    if is_pdf(file) {
        system::jpeg_of(pdf::first_page(file)?)
    } else {
        system::make(file)
    }
}

#[cfg(windows)]
mod system {
    use super::{Page, Path, Picture, SIDE};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, HBITMAP, ReleaseDC,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
        IWICImagingFactory, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, STREAM_SEEK_END, STREAM_SEEK_SET,
    };
    use windows::Win32::UI::Shell::{
        IShellItem, IThumbnailCache, LocalThumbnailCache, SHCreateItemFromParsingName,
        SHCreateMemStream, WTS_EXTRACTDONOTCACHE, WTS_FORCEEXTRACTION, WTSAT_ARGB,
    };
    use windows::core::{Error, HSTRING, Result};

    struct Apartment;

    impl Apartment {
        fn enter() -> Option<Self> {
            // SAFETY: balanced by the drop on this same thread, after every
            // interface used in between is released.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .ok()?;
            Some(Self)
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: only made after CoInitializeEx succeeded on this thread.
            unsafe { CoUninitialize() }
        }
    }

    pub fn make(file: &Path) -> Option<Picture> {
        let _apartment = Apartment::enter()?;
        picture(file).ok()
    }

    pub fn jpeg_of(page: Page) -> Option<Picture> {
        let _apartment = Apartment::enter()?;
        let Page {
            width,
            height,
            rgb: mut bgr,
        } = page;
        bgr.as_chunks_mut::<3>()
            .0
            .iter_mut()
            .for_each(|pixel| pixel.swap(0, 2));
        Some(Picture {
            jpeg: jpeg(&bgr, width, height).ok()?,
            width,
            height,
        })
    }

    /// The shell does not take the `\\?\` form of canonical paths.
    pub(super) fn plain(path: &str) -> String {
        if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{share}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
        }
    }

    fn picture(file: &Path) -> Result<Picture> {
        let path = HSTRING::from(plain(file.to_str().ok_or_else(Error::empty)?));
        // SAFETY: COM is initialized; every out pointer is a live local.
        let (bitmap, alpha) = unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&path, None)?;
            let cache: IThumbnailCache =
                CoCreateInstance(&LocalThumbnailCache, None, CLSCTX_INPROC_SERVER)?;
            let mut bitmap = None;
            cache.GetThumbnail(
                &item,
                SIDE,
                WTS_FORCEEXTRACTION | WTS_EXTRACTDONOTCACHE,
                Some(&mut bitmap),
                None,
                None,
            )?;
            let bitmap = bitmap.ok_or_else(Error::empty)?;
            let alpha = bitmap.GetFormat()? == WTSAT_ARGB;
            (bitmap, alpha)
        };
        // SAFETY: the handle belongs to `bitmap`, alive until the end.
        let (width, height) = unsafe { bitmap.GetSize() }.map(|size| (size.cx, size.cy))?;
        let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
            return Err(Error::empty());
        };
        if !(1..=SIDE).contains(&width) || !(1..=SIDE).contains(&height) {
            return Err(Error::empty());
        }
        // SAFETY: as above.
        let pixels = pixels(unsafe { bitmap.GetSharedBitmap() }?, width, height)?;
        let jpeg = jpeg(&super::opaque(&pixels, alpha), width, height)?;
        Ok(Picture {
            jpeg,
            width,
            height,
        })
    }

    /// Blue, green, red and alpha of each pixel, from the top.
    fn pixels(bitmap: HBITMAP, width: u32, height: u32) -> Result<Vec<u8>> {
        let mut pixels = vec![0_u8; width as usize * height as usize * 4];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: `pixels` holds `height` lines of `width` 32-bit pixels, as
        // `info` says; the screen's DC is released right after.
        let lines = unsafe {
            let screen = GetDC(None);
            let lines = GetDIBits(
                screen,
                bitmap,
                0,
                height,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, screen);
            lines
        };
        if lines as u32 == height {
            Ok(pixels)
        } else {
            Err(Error::empty())
        }
    }

    fn jpeg(bgr: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
        // SAFETY: COM is initialized; the buffers outlive the calls and have
        // the sizes given.
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = SHCreateMemStream(None).ok_or_else(Error::empty)?;
            let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(Error::empty)?;
            frame.Initialize(None)?;
            frame.SetSize(width, height)?;
            let mut format = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut format)?;
            if format != GUID_WICPixelFormat24bppBGR {
                return Err(Error::empty());
            }
            frame.WritePixels(height, width * 3, bgr)?;
            frame.Commit()?;
            encoder.Commit()?;
            let mut size = 0;
            stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
            stream.Seek(0, STREAM_SEEK_SET, None)?;
            let mut bytes = vec![0_u8; size as usize];
            let mut read = 0;
            stream
                .Read(bytes.as_mut_ptr().cast(), size as u32, Some(&mut read))
                .ok()?;
            bytes.truncate(read as usize);
            Ok(bytes)
        }
    }
}

/// Drops the alpha of premultiplied BGRA pixels, over white: a JPEG has none,
/// and a drawing on a clear ground would come out on black.
#[cfg(any(windows, test))]
fn opaque(pixels: &[u8], alpha: bool) -> Vec<u8> {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[blue, green, red, over]| {
            let ground = if alpha { 255 - over } else { 0 };
            [blue, green, red].map(|color| color.saturating_add(ground))
        })
        .collect()
}

#[cfg(target_os = "linux")]
mod system {
    use super::{Page, Path, Picture, SIDE};
    use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
    use gtk::glib::Bytes;

    /// A larger photo is not decoded: it could take all the memory.
    const MAX_PIXELS: i64 = 150_000_000;

    pub fn make(file: &Path) -> Option<Picture> {
        let (_, width, height) = Pixbuf::file_info(file)?;
        if i64::from(width) * i64::from(height) > MAX_PIXELS {
            return None;
        }
        let side = SIDE as i32;
        let photo = Pixbuf::from_file_at_scale(file, side.min(width), side.min(height), true)
            .ok()?
            .apply_embedded_orientation()?;
        // Over white, as a JPEG has no clear ground.
        let white = 0x00ff_ffff;
        let photo = photo.composite_color_simple(
            photo.width(),
            photo.height(),
            InterpType::Nearest,
            255,
            16,
            white,
            white,
        )?;
        saved(&photo)
    }

    pub fn jpeg_of(page: Page) -> Option<Picture> {
        let (width, height) = (page.width as i32, page.height as i32);
        let rgb = Bytes::from_owned(page.rgb);
        let photo = Pixbuf::from_bytes(&rgb, Colorspace::Rgb, false, 8, width, height, width * 3);
        saved(&photo)
    }

    fn saved(photo: &Pixbuf) -> Option<Picture> {
        let jpeg = photo.save_to_bufferv("jpeg", &[("quality", "85")]).ok()?;
        Some(Picture {
            jpeg,
            width: photo.width().try_into().ok()?,
            height: photo.height().try_into().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_pixels_become_white() {
        let pixels = [0, 0, 0, 0, 10, 20, 30, 255, 100, 0, 0, 128];
        assert_eq!(
            opaque(&pixels, true),
            [255, 255, 255, 10, 20, 30, 227, 127, 127]
        );
        // The fourth byte means nothing without alpha.
        assert_eq!(opaque(&pixels, false), [0, 0, 0, 10, 20, 30, 100, 0, 0]);
    }

    #[cfg(windows)]
    #[test]
    fn the_shell_gets_ordinary_paths() {
        assert_eq!(system::plain(r"\\?\C:\a\b.jpg"), r"C:\a\b.jpg");
        assert_eq!(system::plain(r"\\?\UNC\pc\a.jpg"), r"\\pc\a.jpg");
        assert_eq!(system::plain(r"C:\a.jpg"), r"C:\a.jpg");
    }

    #[test]
    fn a_drawn_page_becomes_a_picture() {
        let page = Page {
            width: 2,
            height: 3,
            rgb: [200, 0, 0].repeat(6),
        };
        let picture = system::jpeg_of(page).unwrap();
        assert!(picture.jpeg.starts_with(&[0xff, 0xd8, 0xff]));
        assert_eq!((picture.width, picture.height), (2, 3));
    }

    #[test]
    fn a_photo_gets_a_picture_and_a_damaged_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        // An 8 x 4 bitmap, all red.
        let mut bmp = b"BM".to_vec();
        for number in [54_u32 + 96, 0, 54, 40, 8, 4] {
            bmp.extend(number.to_le_bytes());
        }
        bmp.extend([1, 0, 24, 0]);
        bmp.extend([0; 24]);
        bmp.extend([0, 0, 255].repeat(32));
        let photo = dir.path().join("red.bmp");
        std::fs::write(&photo, &bmp).unwrap();
        let picture = make(&photo.canonicalize().unwrap()).unwrap();
        assert!(picture.jpeg.starts_with(&[0xff, 0xd8, 0xff]));
        assert_eq!(picture.width, 2 * picture.height);

        let damaged = dir.path().join("damaged.jpg");
        std::fs::write(&damaged, b"not a photo").unwrap();
        assert_eq!(make(&damaged.canonicalize().unwrap()), None);
        assert_eq!(make(&dir.path().join("missing.jpg")), None);
    }
}
