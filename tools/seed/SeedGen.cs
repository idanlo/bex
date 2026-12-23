// Fast file generation for seed-vm.ps1, compiled by Add-Type (Windows PowerShell 5.1, so C# 5 only).
// All content, names, sizes and times of C:\BexTest derive from a fixed seed. ASCII source only:
// non-Latin names are written as \u escapes.
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace Bex
{
    // splitmix64: the same sequence on every machine and .NET version.
    public class Rng
    {
        ulong state;
        public Rng(ulong seed) { state = seed * 0x9E3779B97F4A7C15UL + 0x1234567UL; }
        public ulong Next()
        {
            ulong z = (state += 0x9E3779B97F4A7C15UL);
            z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9UL;
            z = (z ^ (z >> 27)) * 0x94D049BB133111EBUL;
            return z ^ (z >> 31);
        }
        public int Int(int exclusive) { return (int)(Next() % (ulong)exclusive); }
        public long Range(long low, long high) { return low + (long)(Next() % (ulong)(high - low + 1)); }
        public double Unit() { return (Next() >> 11) / (double)(1UL << 53); }
        public T Pick<T>(T[] items) { return items[Int(items.Length)]; }
        // Log-uniform: small values are common, large ones rare.
        public long Heavy(long low, long high) { return (long)(low * Math.Pow(high / (double)low, Unit())); }
    }

    public class Entry
    {
        public string Path;
        public long Size;
        public DateTime Time; // UTC
        public Entry(string path, long size, DateTime time) { Path = path; Size = size; Time = time; }
    }

    public class Totals
    {
        public long Files, Folders, Bytes, Allocated, Links;
        public override string ToString()
        {
            return string.Format(CultureInfo.InvariantCulture, "{0:N0} files, {1:N0} folders, {2:N0} bytes, {3:N0} on disk",
                Files, Folders, Bytes, Allocated);
        }
    }

    public static class Seed
    {
        // Every generated time counts back from here, so a rerun gives the same tree.
        static readonly DateTime Anchor = new DateTime(2026, 12, 23, 12, 0, 0, DateTimeKind.Utc);
        const int RealLimit = 4096; // in storage\, files above this are sparse and occupy nothing

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr security, uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool CreateDirectoryW(string name, IntPtr security);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool SetFileAttributesW(string name, uint attributes);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern uint GetFileAttributesW(string name);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool CreateHardLinkW(string name, string existing, IntPtr security);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool WriteFile(SafeFileHandle file, byte[] data, int count, out int written, IntPtr overlapped);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetFileTime(SafeFileHandle file, ref long created, ref long accessed, ref long written);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetFileInformationByHandle(SafeFileHandle file, int kind, ref long info, int size);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool DeviceIoControl(SafeFileHandle file, uint code, IntPtr input, int inputSize, IntPtr output, int outputSize, out int returned, IntPtr overlapped);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int kind, out StandardInfo info, int size);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern IntPtr FindFirstFileExW(string pattern, int level, out FindData data, int search, IntPtr filter, int flags);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool FindNextFileW(IntPtr find, out FindData data);
        [DllImport("kernel32.dll")]
        static extern bool FindClose(IntPtr find);
        [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)]
        static extern int StrCmpLogicalW(string a, string b);

        [StructLayout(LayoutKind.Sequential)]
        struct StandardInfo { public long Allocation, End; public uint Links; public byte DeletePending, Directory; }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode, Pack = 4)]
        struct FindData
        {
            public uint Attributes;
            public long Created, Accessed, Written;
            public uint SizeHigh, SizeLow, Reserved0, Reserved1;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 14)] public string ShortName;
        }

        // The \\?\ form: no length limit, and names Win32 would otherwise rewrite are kept.
        static string Raw(string path) { return path.StartsWith(@"\\") ? path : @"\\?\" + path; }

        static Exception Failure(string what) { return new IOException(what + ": " + new Win32Exception().Message); }

        public static void MakeFolder(string path)
        {
            if (CreateDirectoryW(Raw(path), IntPtr.Zero)) return;
            int error = Marshal.GetLastWin32Error();
            if (error == 183) return; // it exists
            if (error == 3)
            {
                MakeFolder(path.Substring(0, path.LastIndexOf('\\')));
                MakeFolder(path);
                return;
            }
            throw Failure("CreateDirectory " + path);
        }

        static SafeFileHandle Open(string path, uint access, uint disposition)
        {
            // Backup semantics also opens folders, open-reparse-point keeps links from being followed.
            SafeFileHandle file = CreateFileW(Raw(path), access, 7, IntPtr.Zero, disposition, 0x02200000, IntPtr.Zero);
            if (file.IsInvalid) throw Failure("CreateFile " + path);
            return file;
        }

        static void SetTime(SafeFileHandle file, DateTime utc, string path)
        {
            long time = utc.ToFileTimeUtc();
            if (!SetFileTime(file, ref time, ref time, ref time)) throw Failure("SetFileTime " + path);
        }

        public static void SetTime(string path, DateTime utc)
        {
            using (SafeFileHandle file = Open(path, 0x100, 3)) SetTime(file, utc, path);
        }

        static void Write(SafeFileHandle file, byte[] data, int count, string path)
        {
            int written;
            if (count > 0 && !WriteFile(file, data, count, out written, IntPtr.Zero)) throw Failure("WriteFile " + path);
        }

        // Writes a new file: `head`, then text or noise up to `size` bytes; or an all-hole sparse file.
        static void Create(string path, long size, DateTime utc, bool sparse)
        {
            using (SafeFileHandle file = Open(path, 0x40000100, 2))
            {
                if (sparse)
                {
                    int ignored;
                    if (!DeviceIoControl(file, 0x900C4, IntPtr.Zero, 0, IntPtr.Zero, 0, out ignored, IntPtr.Zero)) throw Failure("Sparse " + path);
                    if (!SetFileInformationByHandle(file, 6, ref size, 8)) throw Failure("SetEndOfFile " + path);
                }
                else if (size > 0)
                {
                    byte[] data = Content(path, (int)size);
                    Write(file, data, data.Length, path);
                }
                SetTime(file, utc, path);
            }
        }

        public static void CreateText(string path, string text, DateTime utc)
        {
            byte[] data = Encoding.UTF8.GetBytes(text);
            using (SafeFileHandle file = Open(path, 0x40000100, 2))
            {
                Write(file, data, data.Length, path);
                SetTime(file, utc, path);
            }
        }

        static void CreateAll(List<Entry> entries, bool sparseAboveLimit)
        {
            Parallel.ForEach(entries, e => Create(e.Path, e.Size, e.Time, sparseAboveLimit && e.Size > RealLimit));
        }

        // ---- content ------------------------------------------------------------------------

        static readonly HashSet<string> TextTypes = new HashSet<string>(
            "txt log md csv json xml html css ts js map py rs cs sql toml ini yml svg".Split(' '));
        static readonly byte[] Png = Convert.FromBase64String("iVBORw0KGgoAAAANSUhEUgAAADAAAAAwAQMAAABtzGvEAAAABlBMVEX///8fX78kRdi1AAAAY0lEQVR42qXQuw2DQBRE0bNPBGSmBDqxS3NplEIJhFhCOw4cEBBZRCNdzUeaFlDuymdCsrSkWIJ0nimdVTnYzsDOrmwcl7KV/tf6TF3gxKCMjCccmH7emeQtKV4Nyf5I2r1DvkCjINXJxMlMAAAAAElFTkSuQmCC");
        static readonly byte[] Jpeg = Convert.FromBase64String("/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABQODxIPDRQSEBIXFRQYHjIhHhwcHj0sLiQySUBMS0dARkVQWnNiUFVtVkVGZIhlbXd7gYKBTmCNl4x9lnN+gXz/2wBDARUXFx4aHjshITt8U0ZTfHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHx8fHz/wAARCAAwADADASIAAhEBAxEB/8QAGQAAAwADAAAAAAAAAAAAAAAAAAQGAgMF/8QAJxAAAQQBAwIHAQEAAAAAAAAAAQACAxEEBRIhMUEGIlFhgZGhI+H/xAAWAQEBAQAAAAAAAAAAAAAAAAADBAX/xAAeEQEAAgICAwEAAAAAAAAAAAABABECEgMEExQhMf/aAAwDAQACEQMRAD8ATQhbsXFly52xQttx6nsB6lZoXNpQLZpQqfF8P40bGnJLpX15hdNv2rlZz6BhyN/kHwuANFrrF+9pvDlUn9nC6kqhM5uDNgyhkwHItrm9ClkKJ8Y4iWQVP4cxWx4ZyC1u+Umnd9o4r7B/FMKq8OziTThHwHROIIvmjzf6fpNw1tA7N6fJ1UIQrJmzn61ityNPkdtbviG9rj2rr+KQVlq84g02cmiXN2AE1ZPH+/CjVJz1tNDq3owTOBmPwckTRgO4pzT3HolkIBpslKCUyvxdZw8hjd0rYn1Za81Xz0Kzn1bCgbZyGPNGhGdxP10+VGoT+fKpN6uF/sd1LUX6jK1zmhjGDytBuvXlJIQhVW2U44mJRP/Z");
        static readonly byte[] Gif = Convert.FromBase64String("R0lGODdhMAAwAIEAAP///xWAPQAAAAAAACwAAAAAMAAwAEAIlgADCBxIsKDBgwgTKlzIsKFDggAiSpxIsWLEhwctatxIEaNBjiAvehxJsqTJkxlDikQpUKVLky5VshwYc6bNmzhz6sRocSfNmB1RAgVZcmhIkkaJIk3aUyhTny0rQp1KtarVq1izatUqc2fSm0wlsgw78STZoCPPSk2rtizbtit5wo0rt61ZtWPJgjXqs+vWv4ADC6YaEAA7");

        static string Extension(string path)
        {
            int dot = path.LastIndexOf('.');
            return dot < path.LastIndexOf('\\') ? "" : path.Substring(dot + 1).ToLowerInvariant();
        }

        static byte[] Content(string path, int size)
        {
            byte[] data = new byte[size];
            string extension = Extension(path), name = path.Substring(path.LastIndexOf('\\') + 1);
            Rng rng = new Rng((ulong)size * 31 + (ulong)name.Length);
            if (TextTypes.Contains(extension))
            {
                byte[] line = Encoding.UTF8.GetBytes(name + " | generated for Bex tests | " + rng.Next().ToString("x16") + "\r\n");
                for (int i = 0; i < size; i++) data[i] = line[i % line.Length];
                return data;
            }
            byte[] head = extension == "png" ? Png : extension == "jpg" ? Jpeg : extension == "gif" ? Gif : new byte[0];
            // 1 KB of noise, repeated: compressible enough, but not all zeros.
            byte[] noise = new byte[1024];
            for (int i = 0; i < noise.Length; i += 8) BitConverter.GetBytes(rng.Next()).CopyTo(noise, i);
            for (int i = 0; i < size; i++) data[i] = i < head.Length ? head[i] : noise[i & 1023];
            return data;
        }

        // ---- C:\BexTest sections --------------------------------------------------------------

        static readonly string[] Words = ("invoice report budget summary contract schedule manifest payroll audit forecast inventory shipment " +
            "customer driver route depot backup export import draft final review notes meeting agenda proposal receipt statement tariff label").Split(' ');
        static readonly string[] Hebrew = { "\u05D3\u05D5\u05D7", "\u05D7\u05E9\u05D1\u05D5\u05E0\u05D9\u05EA", "\u05E1\u05D9\u05DB\u05D5\u05DD", "\u05D4\u05D6\u05DE\u05E0\u05D4" }; // report, invoice, summary, order

        static string Title(string s) { return char.ToUpperInvariant(s[0]) + s.Substring(1); }

        // `i` is part of every name, so names are unique.
        static string MixedName(Rng r, int i, DateTime t)
        {
            string a = r.Pick(Words), b = r.Pick(Words), day = t.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
            switch (r.Int(13))
            {
                case 0: return "IMG_" + i.ToString("D4") + "." + r.Pick(new[] { "jpg", "jpg", "jpg", "heic" });
                case 1: return "DSC" + i.ToString("D5") + "." + r.Pick(new[] { "jpg", "png", "tiff" });
                case 2: return "invoice-" + t.Year + "-" + i.ToString("D5") + ".pdf";
                case 3: return Title(a) + " " + b + " " + i + "." + r.Pick(new[] { "docx", "xlsx", "pptx" });
                case 4: return "Screenshot " + day + " " + i.ToString("D6") + ".png";
                case 5: return "service-" + day + "." + i + ".log";
                case 6: return "backup_" + r.Next().ToString("x16").Substring(0, 6) + "_" + i + "." + r.Pick(new[] { "zip", "7z", "bak", "sql" });
                case 7: return a + "_" + b + "_" + i + "." + r.Pick(new[] { "rs", "ts", "py", "cs", "json", "css", "html", "xml" });
                case 8: return a + " (" + i + ")." + r.Pick(new[] { "csv", "txt", "md" });
                case 9: return "Recording " + i + "." + r.Pick(new[] { "mp3", "wav", "mp4" });
                case 10: return r.Next().ToString("x16") + "-" + i + "." + r.Pick(new[] { "tmp", "dat", "ini" });
                case 11: return r.Pick(Hebrew) + " " + i + "." + r.Pick(new[] { "docx", "pdf", "txt" });
                default: return "Copy of " + a + " " + i + "." + r.Pick(new[] { "gif", "webp", "exe", "dll", "txt" });
            }
        }

        static DateTime Within(Rng r, int days) { return Anchor.AddSeconds(-(double)r.Range(60, days * 86400L)); }

        public static void ManyFiles(string root, int count)
        {
            MakeFolder(root);
            List<Entry> entries = new List<Entry>(count);
            for (int i = 1; i <= count; i++)
            {
                Rng r = new Rng((ulong)i);
                DateTime t = Within(r, 5 * 365);
                double kind = r.Unit();
                long size = kind < 0.01 ? 0 : kind < 0.60 ? r.Range(1, 600) : kind < 0.87 ? r.Range(601, 6000)
                    : kind < 0.98 ? r.Range(6001, 24000) : r.Range(24001, 65536);
                entries.Add(new Entry(root + "\\" + MixedName(r, i, t), size, t));
            }
            CreateAll(entries, false);
        }

        public static void ManyFolders(string root, int count)
        {
            MakeFolder(root);
            Parallel.For(1, count + 1, i =>
            {
                Rng r = new Rng((ulong)i + 7000000);
                DateTime t = Within(r, 3 * 365);
                string folder = root + "\\" + Title(r.Pick(Words)) + " " + r.Pick(Words) + " " + i;
                MakeFolder(folder);
                for (int f = 0; f < i % 3; f++) Create(folder + "\\item-" + (f + 1) + ".txt", r.Range(20, 500), t, false);
                SetTime(folder, t);
            });
        }

        public static void Deep(string root, int levels)
        {
            string folder = root;
            for (int level = 1; level <= levels; level++)
            {
                folder += "\\" + level.ToString("D2");
                MakeFolder(folder);
                CreateText(folder + "\\level-" + level.ToString("D2") + ".txt", "Level " + level + " of " + levels + "\r\n", Anchor.AddDays(-level));
            }
        }

        // Returns the full path of the deepest file (over 300 characters).
        public static string LongPath(string root)
        {
            string folder = root;
            for (int i = 1; i <= 6; i++)
            {
                folder += "\\Department of very descriptive folder names - part " + i;
                MakeFolder(folder);
                CreateText(folder + "\\readme-" + i + ".txt", "Folder " + i + " of 6\r\n", Anchor.AddDays(-i));
            }
            string file = folder + "\\file at the end of a long path.txt";
            CreateText(file, "This path has " + file.Length + " characters.\r\n", Anchor);
            return file;
        }

        static string Fill(string start, string filler, string end, int length)
        {
            StringBuilder s = new StringBuilder(start);
            while (s.Length < length - end.Length) s.Append(filler[(s.Length - start.Length) % filler.Length]);
            return s.Append(end).ToString();
        }

        static void NameSet(string folder, params string[] names)
        {
            MakeFolder(folder);
            for (int i = 0; i < names.Length; i++)
            {
                string path = folder + "\\" + names[i];
                CreateText(path, "Name (" + names[i].Length + " UTF-16 units): " + names[i] + "\r\n", Anchor.AddHours(-i));
            }
        }

        public static void Names(string root)
        {
            NameSet(root + @"\natural-sort", "file1.txt", "file2.txt", "file3.txt", "file10.txt", "file010.txt", "file20.txt", "file100.txt",
                "File 1.txt", "File 2.txt", "File 2 (copy).txt", "File 10.txt", "IMG_0009.jpg.txt", "IMG_0010.jpg.txt", "IMG_9.jpg.txt",
                "IMG_100.jpg.txt", "v1.9.txt", "v1.10.txt", "v1.10.1.txt", "v1.2.txt", "Chapter 1.md", "Chapter 2.md", "Chapter 11.md",
                "1.txt", "2.txt", "10.txt", "001.txt", "2026-1-9.log", "2026-01-10.log", "a1b2.txt", "a1b10.txt", "a.txt", "B.txt", "c.txt",
                "_underscore.txt", "-dash.txt", "x99999999999999999999.txt", "x100000000000000000000.txt");
            NameSet(root + @"\unicode",
                "\u05E9\u05DC\u05D5\u05DD \u05E2\u05D5\u05DC\u05DD.txt",                        // Hebrew: hello world
                "\u05D3\u05D5\u05D7 \u05E8\u05D1\u05E2\u05D5\u05E0\u05D9 2026 (\u05E1\u05D5\u05E4\u05D9).txt", // Hebrew: quarterly report 2026 (final)
                "Report \u05D3\u05D5\u05D7 2026 v2.txt",                                         // mixed direction
                "\u0645\u0631\u062D\u0628\u0627 \u0628\u0627\u0644\u0639\u0627\u0644\u0645.txt", // Arabic: hello world
                "\u062A\u0642\u0631\u064A\u0631 \u0662\u0660\u0662\u0666.txt",                   // Arabic: report 2026, Arabic digits
                "\u65E5\u672C\u8A9E\u306E\u30D5\u30A1\u30A4\u30EB.txt",                          // Japanese
                "\u4E2D\u6587\u6587\u4EF6.txt",                                                  // Chinese
                "\uD55C\uAD6D\uC5B4 \uD30C\uC77C.txt",                                           // Korean
                "\u0E2A\u0E27\u0E31\u0E2A\u0E14\u0E35.txt",                                      // Thai
                "\u041F\u0440\u0438\u0432\u0435\u0442.txt",                                      // Russian
                "\uD83D\uDE9A delivery truck.txt",
                "\uD83D\uDC68\u200D\uD83D\uDC69\u200D\uD83D\uDC67\u200D\uD83D\uDC66 family (ZWJ).txt",
                "\uD83C\uDDEE\uD83C\uDDF1 flag.txt",
                "\uD83D\uDC4D\uD83C\uDFFD thumbs up (skin tone).txt",
                "caf\u00E9 composed.txt", "cafe\u0301 decomposed.txt", "a\u0310\u0324e\u0308\u0323 stacked marks.txt",
                "\uFF26\uFF35\uFF2C\uFF2C width.txt",
                "zero\u200Bwidth space.txt",
                "invoice\u202Efdp.txt",                                                          // right-to-left override: shows as "invoicetxt.pdf"
                "lone surrogate \uD800.txt");                                                    // legal in NTFS, not valid UTF-16
            NameSet(root + @"\leading", ".gitignore", ".env.example", "..two dots.txt", "...three dots.txt", " one leading space.txt",
                "   three leading spaces.txt", "inner   spaces   kept.txt", ".hidden-looking");
            NameSet(root + @"\punctuation", "!#$%&'()+,-.;=@[]^_`{}~ all legal.txt", "#hash.txt", "100% done.txt", "Q&A.txt", "don't.txt",
                "(parentheses).txt", "[brackets].txt", "{braces}.txt", "semi;colon.txt", "comma, name.txt", "plus+minus-.txt", "equals=.txt",
                "at@sign.txt", "caret^.txt", "back`tick.txt", "tilde~1.txt", "%PATH%.txt", "$HOME.txt", "\u201Ccurly quotes\u201D.txt",
                "em\u2014dash.txt", "a.b.c.tar.gz.txt", "no extension", "ends with dash-", "UPPER.TXT", "lower.txt");
            NameSet(root + @"\long", Fill("long 250 ", "abcdefghi-", ".txt", 250), Fill("long 255 ", "abcdefghi-", ".txt", 255),
                Fill("\u05D0\u05E8\u05D5\u05DA 250 ", "\u05D0\u05D1\u05D2\u05D3\u05D4\u05D5\u05D6\u05D7\u05D8 ", ".txt", 250));
            // These need a \\?\ path: plain Win32 calls strip or redirect the name.
            NameSet(root + @"\ntfs-only", "trailing dot.", "trailing space ", "CON", "NUL.txt", "aux.log", "COM1");
        }

        // Sorted as File Explorer does.
        public static string[] ExplorerOrder(string folder)
        {
            string[] names = Array.ConvertAll(Directory.GetFiles(folder), p => p.Substring(p.LastIndexOf('\\') + 1));
            Array.Sort(names, StrCmpLogicalW);
            return names;
        }

        public static void HardLink(string link, string existing)
        {
            if (!CreateHardLinkW(Raw(link), Raw(existing), IntPtr.Zero)) throw Failure("CreateHardLink " + link);
        }

        public static void SetAttributes(string path, uint attributes)
        {
            if (!SetFileAttributesW(Raw(path), attributes)) throw Failure("SetFileAttributes " + path);
        }

        public static void Text(string path, int size) { Create(path, size, Anchor.AddDays(-3), false); }
        public static void Sparse(string path, long size) { Create(path, size, Anchor.AddDays(-3), true); }

        const long MB = 1048576, GB = 1073741824;

        public static readonly object[,] HugeFiles = {
            { @"VMs\win-server-2022\win-server-2022.vhdx", 25 * GB }, { @"VMs\dev-box\dev-box.vmdk", 18 * GB },
            { @"VMs\ubuntu-build\ubuntu-build.vhdx", 12 * GB }, { @"VMs\Snapshots\dev-box-2026-10.avhdx", 6 * GB },
            { @"Backups\SQL\meridian_prod_full_2026-12-20.bak", 14 * GB }, { @"Backups\SQL\meridian_prod_full_2026-12-13.bak", 13 * GB },
            { @"Backups\SQL\meridian_prod_full_2026-12-06.bak", 9 * GB }, { @"Backups\Disk images\laptop-2025.wim", 8 * GB },
            { @"Videos\Raw footage\GX010041.MP4", 11 * GB }, { @"Videos\Raw footage\GX010042.MP4", 7 * GB },
            { @"Videos\Raw footage\GX010043.MP4", 5 * GB }, { @"Videos\Raw footage\GX010044.MP4", 4 * GB },
            { @"Mail\archive-2019-2023.pst", 3 * GB }, { @"Mail\archive-2024.pst", 2 * GB } };

        // `fileCount` files in `folderCount` folders below root, 14 of them huge. Files above 4 KB are sparse.
        public static void Storage(string root, int fileCount, int folderCount)
        {
            Rng r = new Rng(2026);
            List<Entry> files = new List<Entry>(fileCount);
            HashSet<string> folders = new HashSet<string>();
            Action<string> folder = path =>
            {
                for (string p = path; p.Length > 0 && folders.Add(p); p = p.Contains("\\") ? p.Substring(0, p.LastIndexOf('\\')) : "") { }
            };
            Action<string, string, long> add = (parent, name, size) =>
            {
                folder(parent);
                files.Add(new Entry(root + "\\" + parent + "\\" + name, size, Within(r, 4 * 365)));
            };
            for (int i = 0; i < HugeFiles.GetLength(0); i++)
            {
                string path = (string)HugeFiles[i, 0];
                int slash = path.LastIndexOf('\\');
                add(path.Substring(0, slash), path.Substring(slash + 1), (long)HugeFiles[i, 1]);
            }
            foreach (string vm in new[] { "win-server-2022", "dev-box", "ubuntu-build" })
                for (int i = 1; i <= 4; i++) add(@"VMs\" + vm, "config-" + i + ".xml", r.Heavy(500, 9000));
            for (int year = 2024; year <= 2026; year++)
                for (int i = 1; i <= 120; i++) add(@"Videos\Exports\" + year, "export-" + year + "-" + i.ToString("D3") + ".mp4", r.Heavy(8 * MB, 700 * MB));
            for (int d = 1; d <= 60; d++)
                for (int i = 1; i <= 30; i++)
                    add(@"Backups\Daily\" + Anchor.AddDays(-d).ToString("yyyy-MM-dd", CultureInfo.InvariantCulture), r.Pick(Words) + "-" + i + "." + r.Pick(new[] { "bak", "zip", "log" }), r.Heavy(4000, 120 * MB));
            for (int year = 2018; year <= 2026; year++)
                for (int month = 1; month <= 12; month++)
                    for (int i = 1; i <= 140; i++)
                        add(@"Photos\" + year + "\\" + month.ToString("D2"), "IMG_" + (month * 1000 + i) + ".jpg", r.Range(1 * MB, 6 * MB));
            for (int artist = 1; artist <= 50; artist++)
                for (int album = 1; album <= 5; album++)
                    for (int i = 1; i <= 11; i++)
                        add(@"Music\Artist " + artist.ToString("D2") + @"\Album " + album, i.ToString("D2") + " - Track.mp3", r.Range(3 * MB, 12 * MB));
            for (int c = 0; c < 256; c++)
                for (int i = 0; i < 75; i++)
                    add(@"AppData\Cache\" + c.ToString("x2"), r.Next().ToString("x16") + i.ToString("x2"), r.Heavy(60, 300000));
            for (int i = 1; i <= 300; i++) add("Downloads", "Setup-" + r.Pick(Words) + "-" + i + "." + r.Pick(new[] { "exe", "msi", "zip", "iso" }), r.Heavy(200000, 800 * MB));
            for (int i = 1; i <= 1500; i++) add("Logs", "service-" + i.ToString("D4") + ".log", r.Heavy(2000, 40 * MB));

            // node_modules-like packages use up the remaining folders, then the remaining files.
            string[] projects = { "portal-frontend", "admin-console", "driver-app", "status-page", "design-system", "landing-site", "order-widget", "docs-site" };
            List<string> packages = new List<string>();
            foreach (string project in projects) folder(@"Projects\" + project + @"\node_modules");
            for (int n = 0; folders.Count < folderCount; n++)
            {
                string package = @"Projects\" + projects[n / 3 % projects.Length] + @"\node_modules\" + Words[n / 3 * 7 % Words.Length] + "-" + Words[n / 3 * 11 % 29] + "-" + n / 3;
                string path = n % 3 == 0 ? package : package + (n % 3 == 1 ? @"\dist" : @"\lib");
                folder(path);
                packages.Add(path);
            }
            string[] types = { "js", "js", "js", "ts", "map", "json", "md", "css" };
            for (int i = 0; files.Count < fileCount; i++)
                add(packages[i % packages.Count], r.Pick(Words) + "-" + i / packages.Count + "." + r.Pick(types), r.Unit() < 0.9 ? r.Heavy(40, 5000) : r.Heavy(5000, 900000));

            List<string> ordered = new List<string>(folders);
            ordered.Sort(StringComparer.Ordinal); // parents come first
            MakeFolder(root);
            foreach (string path in ordered) MakeFolder(root + "\\" + path);
            CreateAll(files, true);
        }

        // The generated part of ops\src: 300 mixed files in 25 folders.
        public static void OpsFiles(string root)
        {
            List<Entry> entries = new List<Entry>();
            for (int i = 1; i <= 300; i++)
            {
                Rng r = new Rng((ulong)i + 9000000);
                DateTime t = Within(r, 365);
                string folder = root + "\\" + (i % 25 < 5 ? "Mixed" : i % 25 < 15 ? @"Mixed\Batch " + (i % 5 + 1) : @"Projects\module-" + (i % 10 + 1) + @"\src");
                MakeFolder(folder);
                entries.Add(new Entry(folder + "\\" + MixedName(r, i, t), r.Heavy(10, 200000), t));
            }
            CreateAll(entries, false);
            MakeFolder(root + @"\Empty folder");
        }

        // A real file of compressible text. Intact ones (size and time) are kept, so a reset is quick.
        public static bool BigFile(string path, int megabytes, int seed)
        {
            DateTime time = Anchor.AddDays(-seed);
            FileInfo info = new FileInfo(path);
            if (info.Exists && info.Length == megabytes * MB && info.LastWriteTimeUtc == time) return false;
            StringBuilder text = new StringBuilder((int)MB + 100);
            Rng r = new Rng((ulong)seed + 5000);
            while (text.Length < MB) text.Append(r.Next().ToString("x16")).Append(",haifa,delivered,").Append(r.Int(90000)).Append("\r\n");
            byte[] block = Encoding.ASCII.GetBytes(text.ToString(0, (int)MB));
            using (SafeFileHandle file = Open(path, 0x40000100, 2))
            {
                for (int i = 0; i < megabytes; i++)
                {
                    Encoding.ASCII.GetBytes("block-" + i.ToString("D10")).CopyTo(block, 0);
                    Write(file, block, block.Length, path);
                }
                SetTime(file, time, path);
            }
            return true;
        }

        // ---- measuring and verifying ------------------------------------------------------------

        // Recursive totals. Links and junctions are counted but never followed.
        public static Totals Measure(string root)
        {
            Totals totals = new Totals();
            Walk(root, totals);
            return totals;
        }

        static void Walk(string folder, Totals totals)
        {
            List<string> children = new List<string>(), files = new List<string>();
            FindData data;
            IntPtr find = FindFirstFileExW(Raw(folder) + @"\*", 1, out data, 0, IntPtr.Zero, 2);
            if (find == new IntPtr(-1)) throw Failure("List " + folder);
            do
            {
                if (data.Name == "." || data.Name == "..") continue;
                bool link = (data.Attributes & 0x400) != 0;
                if (link) Interlocked.Increment(ref totals.Links);
                if ((data.Attributes & 0x10) == 0)
                {
                    Interlocked.Increment(ref totals.Files);
                    Interlocked.Add(ref totals.Bytes, ((long)data.SizeHigh << 32) + data.SizeLow);
                    files.Add(data.Name);
                }
                else
                {
                    Interlocked.Increment(ref totals.Folders);
                    if (!link) children.Add(data.Name);
                }
            } while (FindNextFileW(find, out data));
            FindClose(find);
            Parallel.ForEach(files, name =>
            {
                using (SafeFileHandle file = Open(folder + "\\" + name, 0x80, 3))
                {
                    StandardInfo info;
                    if (GetFileInformationByHandleEx(file, 1, out info, Marshal.SizeOf(typeof(StandardInfo)))) Interlocked.Add(ref totals.Allocated, info.Allocation);
                }
            });
            Parallel.ForEach(children, name => Walk(folder + "\\" + name, totals));
        }

        // "rel:<days ago>:<HH:mm:ss>" counts from today; "abs:<ISO local time>" is fixed.
        static DateTime When(string text)
        {
            if (text.StartsWith("abs:")) return DateTime.Parse(text.Substring(4), CultureInfo.InvariantCulture);
            string[] parts = text.Split(new[] { ':' }, 3);
            DateTime time = DateTime.Today.AddDays(-int.Parse(parts[1])).Add(TimeSpan.Parse(parts[2], CultureInfo.InvariantCulture));
            return time < DateTime.Now ? time : DateTime.Now.AddMinutes(-2);
        }

        // Gives copied files (and their subfolders) the times in the manifest, and marks downloads as from the web.
        public static int ApplyManifest(string manifest, string root)
        {
            Dictionary<string, DateTime> folders = new Dictionary<string, DateTime>();
            string[] lines = File.ReadAllLines(manifest, Encoding.UTF8);
            foreach (string line in lines)
            {
                string[] f = line.Split('\t');
                string path = root + "\\" + f[0].Replace('/', '\\');
                DateTime time = When(f[3]).ToUniversalTime();
                SetAttributes(path, 0x20);
                if (f[4] == "1") CreateText(path + ":Zone.Identifier", "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.com/\r\nHostUrl=https://example.com/download\r\n", time);
                SetTime(path, time);
                for (string p = path.Substring(0, path.LastIndexOf('\\')); p.Length > root.Length; p = p.Substring(0, p.LastIndexOf('\\')))
                    if (!folders.ContainsKey(p) || folders[p] < time) folders[p] = time;
            }
            foreach (KeyValuePair<string, DateTime> pair in folders) SetTime(pair.Key, pair.Value);
            return lines.Length;
        }

        // Compares size and SHA-256 of every manifest file; returns the problems.
        public static string[] CheckManifest(string manifest, string root)
        {
            List<string> problems = new List<string>();
            Parallel.ForEach(File.ReadAllLines(manifest, Encoding.UTF8), line =>
            {
                string[] f = line.Split('\t');
                string path = root + "\\" + f[0].Replace('/', '\\'), problem = null;
                FileInfo info = new FileInfo(path);
                if (!info.Exists) problem = "missing: " + f[0];
                else if (info.Length != long.Parse(f[1])) problem = "size " + info.Length + ", expected " + f[1] + ": " + f[0];
                else
                    using (SHA256 sha = SHA256.Create())
                    using (FileStream stream = File.OpenRead(path))
                        if (BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "").ToLowerInvariant() != f[2]) problem = "content differs: " + f[0];
                if (problem != null) lock (problems) problems.Add(problem);
            });
            return problems.ToArray();
        }
    }
}
