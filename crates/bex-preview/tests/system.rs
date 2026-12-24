//! The system's PDF renderer in its process: that it draws, that it has a limit, and that it can be stopped.

// Clippy allows it in tests, and doesn't see that this whole file is one.
#![allow(clippy::unwrap_used)]

#[cfg(windows)]
fn main() {
    bex_preview::pdf::serve_if_asked();
    windows::draws_and_waits();
    windows::a_page_that_unpacks_to_gigabytes();
    windows::a_page_nobody_wants();
    windows::a_file_that_goes_away();
    println!("all passed");
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod windows {
    use std::{
        io::{self, Write},
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering::Relaxed},
        },
        thread,
        time::{Duration, Instant},
    };

    use bex_preview::{
        Bitmap, ByteSource, Cancel, Fail, PagedDoc, Reach, pdf::PdfDoc, source::MemSource,
    };

    const RED_CORNER: &[u8] = b"1 0 0 rg 0 50 100 50 re f";

    /// A document with these contents of pages, each with what its dictionary says besides the length.
    fn pdf(pages: &[(&str, &[u8])]) -> Vec<u8> {
        let kids = (0..pages.len()).map(|i| format!("{} 0 R ", 3 + 2 * i));
        let mut objects = vec![
            b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
            format!(
                "<</Type/Pages/Count {}/MediaBox[0 0 200 100]/Kids[{}]>>",
                pages.len(),
                kids.collect::<String>()
            )
            .into(),
        ];
        for (i, (dict, bytes)) in pages.iter().enumerate() {
            let contents = 4 + 2 * i;
            objects.push(
                format!("<</Type/Page/Parent 2 0 R/Resources<<>>/Contents {contents} 0 R>>").into(),
            );
            let head = format!("<<{dict}/Length {}>>stream\n", bytes.len());
            objects.push([head.as_bytes(), bytes, b"\nendstream"].concat());
        }
        let mut file = b"%PDF-1.4\n".to_vec();
        let mut table = String::new();
        for (i, object) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", file.len());
            file.extend(format!("{} 0 obj", i + 1).bytes());
            file.extend(object);
            file.extend(b"\nendobj\n");
        }
        let (count, start) = (objects.len() + 1, file.len());
        let end = format!(
            "xref\n0 {count}\n0000000000 65535 f \n{table}trailer<</Size {count}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
        );
        file.extend(end.bytes());
        file
    }

    /// Spaces, 3 GB of them.
    fn vast() -> Vec<u8> {
        let level = flate2::Compression::best();
        let mut to = flate2::write::ZlibEncoder::new(Vec::new(), level);
        let piece = vec![b' '; 1 << 20];
        (0..3000).for_each(|_| to.write_all(&piece).unwrap());
        to.finish().unwrap()
    }

    fn open(source: impl ByteSource + 'static) -> PdfDoc {
        PdfDoc::open_with_system(Arc::new(source), None, &Cancel::new()).unwrap()
    }

    fn assert_red_corner(page: &Bitmap) {
        assert_eq!((page.width(), page.height()), (400, 200));
        let pixel = |x: usize, y: usize| &page.bytes()[(y * 400 + x) * 4..][..4];
        assert_eq!(pixel(10, 10), [0, 0, 255, 255]);
        assert_eq!(pixel(390, 10), [255; 4]);
        assert_eq!(pixel(10, 190), [255; 4]);
    }

    pub fn draws_and_waits() {
        let doc = open(MemSource::new(pdf(&[("", RED_CORNER), ("", b"")])));
        assert_eq!(doc.page_count(), 2);
        let (width, height) = doc.page_size(1);
        assert!((width - 200.0).abs() < 0.01 && (height - 100.0).abs() < 0.01);
        let page = |i| doc.render(i, (400, 400), &Cancel::new());
        for _ in 0..2 {
            let start = Instant::now();
            assert_red_corner(&page(0).unwrap());
            println!("a page in {:?}", start.elapsed());
        }
        assert!(matches!(page(2), Err(Fail::Damaged)));
        // By then it has ended because it had nothing to do.
        thread::sleep(bex_core::worker::IDLE + Duration::from_secs(1));
        let start = Instant::now();
        assert_red_corner(&page(0).unwrap());
        println!("with a new process in {:?}", start.elapsed());

        let nonsense = Arc::new(MemSource::new(b"no PDF".to_vec()));
        assert!(PdfDoc::open_with_system(nonsense, None, &Cancel::new()).is_err());
    }

    pub fn a_page_that_unpacks_to_gigabytes() {
        let file = pdf(&[("/Filter/FlateDecode", &vast()), ("", RED_CORNER)]);
        let doc = open(MemSource::new(file));
        let start = Instant::now();
        let result = doc.render(0, (400, 400), &Cancel::new());
        println!(
            "gave up after {:?}: {:?}",
            start.elapsed(),
            result.as_ref().err()
        );
        assert!(start.elapsed() < Duration::from_secs(20));
        // The others can still be seen.
        assert_red_corner(&doc.render(1, (400, 400), &Cancel::new()).unwrap());
    }

    pub fn a_page_nobody_wants() {
        let curve = "0 0 m 200 0 0 100 200 100 c 0 90 100 50 9 9 c f*\n".repeat(200_000);
        let doc = open(MemSource::new(pdf(&[
            ("", curve.as_bytes()),
            ("", RED_CORNER),
        ])));
        let cancel = Cancel::new();
        let canceller = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            canceller.cancel();
        });
        let start = Instant::now();
        let result = doc.render(0, (4000, 4000), &cancel);
        assert!(matches!(result, Err(Fail::Cancelled)));
        println!("cancelled after {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_millis(1500));
        assert_red_corner(&doc.render(1, (400, 400), &Cancel::new()).unwrap());
    }

    /// A share that is unplugged.
    struct Unplugged(MemSource, Arc<AtomicBool>);

    impl ByteSource for Unplugged {
        fn len(&self) -> u64 {
            self.0.len()
        }

        fn local_path(&self) -> Option<&Path> {
            None
        }

        fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
            if self.1.load(Relaxed) {
                return Err(io::Error::other("unplugged"));
            }
            // Little by little, so that it has not been read whole when it goes away.
            let n = buf.len().min(4096);
            self.0.read_at(offset, &mut buf[..n], cancel)
        }

        fn reach(&self) -> Reach {
            Reach::Share
        }
    }

    pub fn a_file_that_goes_away() {
        let gone = Arc::new(AtomicBool::new(false));
        let long = [&b" ".repeat(4 << 20)[..], RED_CORNER].concat();
        let file = MemSource::new(pdf(&[("", RED_CORNER), ("", &long)]));
        let doc = open(Unplugged(file, gone.clone()));
        assert_red_corner(&doc.render(0, (400, 400), &Cancel::new()).unwrap());
        gone.store(true, Relaxed);
        let start = Instant::now();
        let result = doc.render(1, (400, 400), &Cancel::new());
        println!("unplugged: {:?} after {:?}", result.err(), start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
