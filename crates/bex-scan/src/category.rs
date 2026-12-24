//! What sort of thing a file is: the seven categories of design-language.md, section 4.

use bex_core::{
    location::Location,
    name::{Name, NameRef},
};

/// A category of files. The Storage tab gives each a colour and shows how much room it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
#[allow(missing_docs)] // `title` says what each is
pub enum Category {
    Documents,
    Pictures,
    /// Video and audio.
    Media,
    /// Archives and disk images, those of virtual machines included.
    Archives,
    Apps,
    /// Code, databases, logs and other data.
    Code,
    /// Windows itself, and everything nobody knows.
    Other,
}

impl Category {
    /// All of them, in the order of the design.
    pub const ALL: [Category; 7] = [
        Self::Documents,
        Self::Pictures,
        Self::Media,
        Self::Archives,
        Self::Apps,
        Self::Code,
        Self::Other,
    ];

    /// The name people see.
    pub fn title(self) -> &'static str {
        match self {
            Self::Documents => "Documents",
            Self::Pictures => "Pictures",
            Self::Media => "Video and audio",
            Self::Archives => "Archives and disk images",
            Self::Apps => "Apps",
            Self::Code => "Code and data",
            Self::Other => "System and other",
        }
    }

    pub(crate) fn from_index(index: u16) -> Self {
        Self::ALL
            .get(usize::from(index))
            .copied()
            .unwrap_or(Self::Other)
    }

    /// By the extension alone. Case doesn't matter.
    pub fn of_extension(extension: &[u8]) -> Self {
        let mut lower = [0; 12];
        let Some(lower) = lower.get_mut(..extension.len()) else {
            return Self::Other;
        };
        lower.copy_from_slice(extension);
        lower.make_ascii_lowercase();
        match &*lower {
            b"pdf" | b"doc" | b"docx" | b"docm" | b"dot" | b"dotx" | b"dotm" | b"rtf" | b"odt"
            | b"txt" | b"md" | b"markdown" | b"tex" | b"ps" | b"xps" | b"oxps" | b"epub"
            | b"mobi" | b"azw" | b"azw3" | b"fb2" | b"djvu" | b"xls" | b"xlsx" | b"xlsm"
            | b"xlsb" | b"xlt" | b"xltx" | b"ods" | b"ppt" | b"pptx" | b"pptm" | b"pps"
            | b"ppsx" | b"pot" | b"potx" | b"odp" | b"key" | b"numbers" | b"pages" | b"one"
            | b"onetoc2" | b"onepkg" | b"pub" | b"vsd" | b"vsdx" | b"pst" | b"ost" | b"eml"
            | b"msg" | b"mbox" | b"ics" | b"vcf" | b"mpp" | b"odg" | b"wpd" | b"wps" | b"chm"
            | b"dwg" | b"dxf" | b"skp" => Self::Documents,

            b"jpg" | b"jpeg" | b"jpe" | b"jfif" | b"png" | b"gif" | b"bmp" | b"dib" | b"tif"
            | b"tiff" | b"webp" | b"heic" | b"heif" | b"hif" | b"avif" | b"jxl" | b"jp2"
            | b"ico" | b"cur" | b"svg" | b"svgz" | b"wmf" | b"emf" | b"cr2" | b"cr3" | b"crw"
            | b"nef" | b"nrw" | b"arw" | b"sr2" | b"dng" | b"orf" | b"rw2" | b"raf" | b"pef"
            | b"srw" | b"x3f" | b"psd" | b"psb" | b"ai" | b"eps" | b"indd" | b"xcf" | b"kra"
            | b"clip" | b"sketch" | b"fig" | b"afphoto" | b"afdesign" | b"exr" | b"hdr"
            | b"tga" | b"dds" | b"xmp" | b"thm" => Self::Pictures,

            b"mp4" | b"m4v" | b"mov" | b"avi" | b"mkv" | b"webm" | b"wmv" | b"mpg" | b"mpeg"
            | b"m2v" | b"m2ts" | b"mts" | b"vob" | b"flv" | b"f4v" | b"3gp" | b"3g2" | b"ogv"
            | b"rm" | b"rmvb" | b"asf" | b"divx" | b"mxf" | b"dv" | b"braw" | b"r3d" | b"insv"
            | b"lrv" | b"mp3" | b"m4a" | b"m4b" | b"m4p" | b"m4r" | b"aac" | b"flac" | b"wav"
            | b"wma" | b"ogg" | b"oga" | b"opus" | b"aif" | b"aiff" | b"ape" | b"mid" | b"midi"
            | b"amr" | b"au" | b"caf" | b"dsf" | b"dff" | b"wv" | b"mka" | b"srt" | b"vtt" => {
                Self::Media
            }

            b"zip" | b"zipx" | b"7z" | b"rar" | b"tar" | b"gz" | b"tgz" | b"bz2" | b"tbz"
            | b"tbz2" | b"xz" | b"txz" | b"zst" | b"tzst" | b"lz" | b"lz4" | b"lzma" | b"lzh"
            | b"lha" | b"arj" | b"cab" | b"z" | b"cpio" | b"iso" | b"img" | b"dmg" | b"nrg"
            | b"mds" | b"vhd" | b"vhdx" | b"avhd" | b"avhdx" | b"vmdk" | b"vdi" | b"qcow"
            | b"qcow2" | b"vmem" | b"vmsn" | b"vmss" | b"vmrs" | b"hds" | b"ova" | b"wim"
            | b"esd" | b"swm" | b"ffu" | b"gho" | b"v2i" | b"tib" | b"tibx" | b"mrimg" | b"vbk"
            | b"vib" | b"vrb" | b"bkf" => Self::Archives,

            b"exe" | b"dll" | b"sys" | b"ocx" | b"com" | b"scr" | b"cpl" | b"drv" | b"efi"
            | b"ax" | b"mui" | b"msi" | b"msp" | b"msu" | b"msm" | b"mst" | b"msix"
            | b"msixbundle" | b"appx" | b"appxbundle" | b"so" | b"dylib" | b"pyd" | b"node"
            | b"apk" | b"aab" | b"ipa" | b"jar" | b"war" | b"vsix" | b"nupkg" | b"deb" | b"rpm"
            | b"asar" | b"winmd" | b"tlb" | b"pri" | b"rll" => Self::Apps,

            b"rs" | b"c" | b"h" | b"cc" | b"cpp" | b"cxx" | b"hpp" | b"hh" | b"hxx" | b"inl"
            | b"m" | b"mm" | b"cs" | b"vb" | b"fs" | b"fsx" | b"java" | b"kt" | b"kts"
            | b"scala" | b"groovy" | b"gradle" | b"go" | b"py" | b"pyw" | b"pyi" | b"pyc"
            | b"ipynb" | b"rb" | b"php" | b"pl" | b"pm" | b"lua" | b"r" | b"jl" | b"swift"
            | b"dart" | b"ex" | b"exs" | b"erl" | b"hs" | b"ml" | b"clj" | b"el" | b"asm"
            | b"s" | b"js" | b"mjs" | b"cjs" | b"jsx" | b"ts" | b"tsx" | b"cts" | b"vue"
            | b"svelte" | b"astro" | b"css" | b"scss" | b"sass" | b"less" | b"html" | b"htm"
            | b"xhtml" | b"mht" | b"mhtml" | b"asp" | b"aspx" | b"jsp" | b"cshtml" | b"razor"
            | b"json" | b"jsonc" | b"json5" | b"jsonl" | b"ndjson" | b"yaml" | b"yml" | b"toml"
            | b"xml" | b"xsd" | b"xsl" | b"xslt" | b"xaml" | b"ini" | b"cfg" | b"conf"
            | b"config" | b"env" | b"properties" | b"plist" | b"reg" | b"sh" | b"bash" | b"zsh"
            | b"ps1" | b"psm1" | b"psd1" | b"bat" | b"cmd" | b"vbs" | b"sql" | b"db" | b"db3"
            | b"sqlite" | b"sqlite3" | b"mdb" | b"accdb" | b"mdf" | b"ndf" | b"ldf" | b"bak"
            | b"trn" | b"dmp" | b"dbf" | b"ibd" | b"myd" | b"myi" | b"parquet" | b"avro"
            | b"orc" | b"feather" | b"arrow" | b"h5" | b"hdf5" | b"npy" | b"npz" | b"pkl"
            | b"pt" | b"pth" | b"onnx" | b"safetensors" | b"gguf" | b"ckpt" | b"tflite"
            | b"csv" | b"tsv" | b"log" | b"etl" | b"evtx" | b"map" | b"wasm" | b"o" | b"obj"
            | b"lib" | b"a" | b"pdb" | b"ilk" | b"idb" | b"ipch" | b"pch" | b"exp" | b"rlib"
            | b"rmeta" | b"d" | b"lock" | b"sln" | b"csproj" | b"vcxproj" | b"props"
            | b"targets" | b"cmake" | b"mk" | b"proto" | b"graphql" | b"diff" | b"patch"
            | b"pack" | b"class" | b"tf" | b"tfstate" => Self::Code,

            _ => Self::Other,
        }
    }
}

/// Where a folder is, as far as that changes what its files are. A `.dll` in `C:\Windows` is part of Windows and not
/// an app, and a `.dat` in `C:\Program Files` belongs to one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Region {
    #[default]
    Anywhere,
    /// The top of a drive.
    Drive,
    Windows,
    Programs,
}

impl Region {
    /// The region of a folder that is scanned.
    pub fn of(at: &Location) -> Self {
        let Some(path) = at.local().filter(|path| path.drive_letter().is_some()) else {
            return Self::Anywhere;
        };
        path.components()
            .fold(Self::Drive, |region, name| region.below(name))
    }

    /// The region of a folder with this name in a folder of this region.
    pub fn below(self, name: NameRef<'_>) -> Self {
        const WINDOWS: [&str; 6] = [
            "Windows",
            "System Volume Information",
            "Recovery",
            "$WinREAgent",
            "$WINDOWS.~BT",
            "Boot",
        ];
        const PROGRAMS: [&str; 3] = [
            "Program Files",
            "Program Files (x86)",
            "Program Files (Arm)",
        ];
        let is = |list: &[&str]| {
            list.iter()
                .any(|known| name.eq_ignore_case(NameRef::new(known)))
        };
        match self {
            Self::Drive if is(&WINDOWS) => Self::Windows,
            Self::Drive if is(&PROGRAMS) => Self::Programs,
            Self::Drive => Self::Anywhere,
            other => other,
        }
    }

    /// The category of a file here.
    pub fn category(self, name: &Name) -> Category {
        let extension = name.as_ref().extension();
        let category = Category::of_extension(extension);
        let is = |known: &[u8]| extension.eq_ignore_ascii_case(known);
        match (self, category) {
            // `pagefile.sys` and `hiberfil.sys` are memory, not drivers.
            (Self::Drive, Category::Apps) if is(b"sys") => Category::Other,
            // `C:\Windows\Installer` keeps the packages of installed apps.
            (Self::Windows, Category::Apps) if is(b"msi") || is(b"msp") => Category::Apps,
            (Self::Windows, Category::Apps | Category::Code) => Category::Other,
            (Self::Programs, Category::Code | Category::Other) => Category::Apps,
            _ => category,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::testing::at;

    fn category(path: &str) -> Category {
        let file = at(path);
        let folder = file.parent().unwrap();
        Region::of(&folder).category(&file.file_name().unwrap())
    }

    #[test]
    fn by_extension() {
        assert_eq!(category(r"C:\VMs\win-build.vhdx"), Category::Archives);
        assert_eq!(category(r"C:\Users\sam\Report.PDF"), Category::Documents);
        assert_eq!(
            category(r"C:\Users\sam\a.unknownextension"),
            Category::Other
        );
        assert_eq!(category(r"C:\Users\sam\Makefile"), Category::Other);
        assert_eq!(category(r"\\nas\video\a.mkv"), Category::Media);
        assert_eq!(category("s3://bucket/logs/a.log"), Category::Code);
    }

    #[test]
    fn by_place() {
        assert_eq!(category(r"C:\pagefile.sys"), Category::Other);
        assert_eq!(category(r"C:\drivers\net.sys"), Category::Apps);
        assert_eq!(
            category(r"C:\windows\System32\shell32.dll"),
            Category::Other
        );
        assert_eq!(category(r"C:\Windows\Installer\1a2b.msi"), Category::Apps);
        assert_eq!(category(r"C:\Windows\Web\img0.jpg"), Category::Pictures);
        assert_eq!(category(r"C:\Program Files\App\data.bin"), Category::Apps);
        assert_eq!(
            category(r"C:\Program Files\App\help.pdf"),
            Category::Documents
        );
        // Only at the top of a drive.
        assert_eq!(category(r"D:\old\Windows\a.dll"), Category::Apps);
    }

    #[test]
    fn indexes_match() {
        for category in Category::ALL {
            assert_eq!(Category::from_index(category as u16), category);
        }
    }
}
