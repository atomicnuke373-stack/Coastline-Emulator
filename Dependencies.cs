// Coastline dependency downloads. GPL-3.0-or-later.
using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace Coastline
{
    public sealed class DependencyPackage
    {
        public string Name { get; private set; }
        public string FileName { get; private set; }
        public string Url { get; private set; }
        public bool IsRust { get; private set; }
        internal DependencyPackage(string name, string fileName, string url, bool rust)
        { Name = name; FileName = fileName; Url = url; IsRust = rust; }
    }

    public static class Dependencies
    {
        public const string RustVersion = "1.98.1";
        public static readonly DependencyPackage Runtime = new DependencyPackage("Microsoft Visual C++ x64 runtime", "vc_redist.x64.exe", "https://aka.ms/vc14/vc_redist.x64.exe", false);
        public static readonly DependencyPackage Rust = new DependencyPackage("Rustup x64", "rustup-init.exe", "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe", true);
        public static readonly DependencyPackage BuildTools = new DependencyPackage("Microsoft C++ Build Tools", "vs_BuildTools.exe", "https://aka.ms/vs/stable/vs_BuildTools.exe", false);
        public static DependencyPackage[] All { get { return new [] { Runtime, Rust, BuildTools }; } }
        public static string DownloadDirectory(string root) { return Path.Combine(Path.GetFullPath(root), "downloads", "dependencies"); }

        public static bool AllowedDownload(DependencyPackage package, Uri uri)
        {
            if (!All.Contains(package) || uri == null || uri.Scheme != "https" || uri.Port != 443 || uri.UserInfo.Length != 0) return false;
            if (package.IsRust) return uri.Host == "static.rust-lang.org";
            return uri.Host == "aka.ms" || uri.Host == "download.visualstudio.microsoft.com" || uri.Host == "download.microsoft.com";
        }
        public static string RuntimeStatus()
        {
            string file = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "vcruntime140.dll");
            return File.Exists(file) ? "Detected: " + FileVersionInfo.GetVersionInfo(file).FileVersion + ". Download to update or repair." : "Not detected. Download the x64 runtime installer.";
        }
        public static string RustStatus()
        {
            string home = Environment.GetEnvironmentVariable("RUSTUP_HOME");
            if (String.IsNullOrEmpty(home)) home = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".rustup");
            bool found = File.Exists(Path.Combine(home, "toolchains", RustVersion + "-x86_64-pc-windows-msvc", "bin", "rustc.exe"));
            return found ? "Rust " + RustVersion + " x64 toolchain found." : "Builds need Rust " + RustVersion + ". Rustup installs and manages it.";
        }
        public static void WriteInstructions(string root)
        {
            string folder = DownloadDirectory(root); Directory.CreateDirectory(folder);
            File.WriteAllText(Path.Combine(folder, "COASTLINE-SETUP.txt"),
                "COASTLINE EMULATOR SETUP\r\n\r\nThese are official dependency installers, not game files.\r\nDownloads are not installations. Open only the installers you need and follow\r\nthe vendor's prompts. Coastline does not run them or accept their terms for you.\r\n\r\n" +
                "TO PLAY THE PACKAGED EMULATOR\r\nUse Windows 11 x64, .NET Framework 4.8 or later (included in Windows 11),\r\na supported DirectX 12 GPU and its current driver.\r\nvc_redist.x64.exe: Microsoft Visual C++ runtime; install or repair if needed.\r\nOptional NVIDIA DLSS files can be downloaded from Coastline's setup screen.\r\nRust and Visual Studio Build Tools are not needed to play the packaged build.\r\n\r\n" +
                "ONLY TO BUILD FROM SOURCE\r\n1. Open vs_BuildTools.exe and select Desktop development with C++.\r\n   Include the MSVC x64/x86 tools and a Windows SDK. This online installer\r\n   downloads the selected components; the full installation can take several GB.\r\n2. Open rustup-init.exe and follow the MSVC installation prompts.\r\n3. In a NEW PowerShell terminal, run:\r\n   rustup toolchain install " + RustVersion + " --profile minimal --target x86_64-pc-windows-msvc --component rustfmt --component clippy\r\n4. In the complete Coastline source checkout, run .\\build-all.ps1.\r\n\r\n" +
                "Official sources:\r\nhttps://learn.microsoft.com/cpp/windows/latest-supported-vc-redist\r\nhttps://rust-lang.org/tools/install/\r\nhttps://visualstudio.microsoft.com/visual-cpp-build-tools/\r\nhttps://www.nvidia.com/en-us/drivers/\r\n", Encoding.UTF8);
        }
        public static string HashFile(string path)
        { using (var hash = SHA256.Create()) using (var file = File.OpenRead(path)) return BitConverter.ToString(hash.ComputeHash(file)).Replace("-", "").ToLowerInvariant(); }
        public static void VerifyFile(DependencyPackage package, string path, string rustHash)
        {
            if (!All.Contains(package)) throw new InvalidDataException("Unknown dependency.");
            using (var file = File.OpenRead(path)) using (var reader = new BinaryReader(file))
            {
                if (file.Length < 64 || reader.ReadUInt16() != 0x5A4D) throw new InvalidDataException("The server did not return an installer.");
                file.Position = 60; uint offset = reader.ReadUInt32();
                if (offset > file.Length - 6) throw new InvalidDataException("The installer is incomplete.");
                file.Position = offset;
                if (reader.ReadUInt32() != 0x4550) throw new InvalidDataException("Invalid installer header.");
            }
            if (package.IsRust)
            {
                if (rustHash == null || rustHash.Length != 64 || !rustHash.All(Uri.IsHexDigit) || !String.Equals(HashFile(path), rustHash, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("Rust's published SHA-256 did not match. Please retry the download.");
            }
            else VerifyMicrosoftSignature(path);
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct TrustFile { public uint Size; [MarshalAs(UnmanagedType.LPWStr)] public string Path; public IntPtr File; public IntPtr Subject; }
        [StructLayout(LayoutKind.Sequential)]
        private struct TrustData
        {
            public uint Size; public IntPtr Callback; public IntPtr Client; public uint Ui; public uint Revocation; public uint Choice;
            public IntPtr File; public uint Action; public IntPtr State; public IntPtr Url; public uint Flags; public uint Context; public IntPtr Signature;
        }
        [DllImport("wintrust.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
        private static extern int WinVerifyTrust(IntPtr window, ref Guid action, ref TrustData data);
        private static void VerifyMicrosoftSignature(string path)
        {
            var file = new TrustFile { Size = (uint)Marshal.SizeOf(typeof(TrustFile)), Path = Path.GetFullPath(path) };
            IntPtr pointer = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(TrustFile)));
            Marshal.StructureToPtr(file, pointer, false);
            var data = new TrustData { Size = (uint)Marshal.SizeOf(typeof(TrustData)), Ui = 2, Choice = 1, File = pointer, Action = 1 };
            var action = new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE");
            try
            {
                if (WinVerifyTrust(new IntPtr(-1), ref action, ref data) != 0) throw new InvalidDataException("Microsoft's installer signature could not be verified.");
                using (var certificate = new X509Certificate2(X509Certificate.CreateFromSignedFile(path)))
                    if (certificate.GetNameInfo(X509NameType.SimpleName, false) != "Microsoft Corporation") throw new InvalidDataException("The installer is not signed by Microsoft Corporation.");
            }
            finally
            {
                data.Action = 2; WinVerifyTrust(new IntPtr(-1), ref action, ref data);
                Marshal.DestroyStructure(pointer, typeof(TrustFile)); Marshal.FreeHGlobal(pointer);
            }
        }
    }

    public sealed class DependencyDownloader : IDisposable
    {
        private readonly HttpClient client;
        public DependencyDownloader() : this(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false }) { }
        // The injected transport lets tests exercise redirects, interrupted transfers and bad responses without installing anything.
        public DependencyDownloader(HttpMessageHandler handler)
        {
            ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12;
            client = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Coastline-Setup/0.1.1");
        }
        private async Task<HttpResponseMessage> Get(DependencyPackage package, Uri uri, CancellationToken token)
        {
            for (int hop = 0; hop < 8; hop++)
            {
                if (!Dependencies.AllowedDownload(package, uri)) throw new InvalidDataException("The download left its official vendor's servers.");
                var response = await client.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, token).ConfigureAwait(false);
                int code = (int)response.StatusCode;
                if (code >= 300 && code < 400)
                {
                    var location = response.Headers.Location; response.Dispose();
                    if (location == null) throw new IOException("The download redirect was empty.");
                    uri = new Uri(uri, location); continue;
                }
                if (!response.IsSuccessStatusCode) { response.Dispose(); throw new IOException("The vendor download returned HTTP " + code + ". Please retry later."); }
                return response;
            }
            throw new IOException("Too many download redirects.");
        }
        private static async Task Copy(Stream input, Stream output, long maximum, long? length, Action<long> progress, CancellationToken token)
        {
            if (length.HasValue && length.Value > maximum) throw new IOException("The dependency download is larger than expected.");
            var buffer = new byte[65536]; long total = 0; int count;
            // .NET Framework network streams may ignore cancellation once the headers have arrived.
            // Closing the response stream also interrupts a stalled body read.
            using (token.Register(() => input.Dispose()))
            {
                try
                {
                    while ((count = await input.ReadAsync(buffer, 0, buffer.Length, token).ConfigureAwait(false)) != 0)
                    {
                        total += count; if (total > maximum) throw new IOException("The dependency download exceeded its size limit.");
                        await output.WriteAsync(buffer, 0, count, token).ConfigureAwait(false); progress(total);
                    }
                }
                catch (Exception) { if (token.IsCancellationRequested) throw new OperationCanceledException(token); throw; }
            }
            token.ThrowIfCancellationRequested();
            if (length.HasValue && length.Value != total) throw new IOException("The dependency download was interrupted.");
        }
        public async Task<string> DownloadAsync(DependencyPackage package, string root, IProgress<string> progress, CancellationToken cancellation)
        {
            if (!Dependencies.All.Contains(package)) throw new InvalidDataException("Unknown dependency.");
            string folder = Dependencies.DownloadDirectory(root); Directory.CreateDirectory(folder);
            string partial = Path.Combine(folder, package.FileName + "." + Guid.NewGuid().ToString("N") + ".partial");
            string destination = Path.Combine(folder, package.FileName);
            using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation))
            {
                timeout.CancelAfter(TimeSpan.FromMinutes(10)); var token = timeout.Token;
                try
                {
                    string checksum = null;
                    if (package.IsRust)
                    {
                        using (var response = await Get(package, new Uri(package.Url + ".sha256"), token).ConfigureAwait(false))
                        using (var input = await response.Content.ReadAsStreamAsync().ConfigureAwait(false))
                        using (var memory = new MemoryStream())
                        {
                            await Copy(input, memory, 1024, response.Content.Headers.ContentLength, delegate { }, token).ConfigureAwait(false);
                            checksum = Encoding.ASCII.GetString(memory.ToArray()).Trim().Split(new [] {' ', '\t', '\r', '\n'}, StringSplitOptions.RemoveEmptyEntries).FirstOrDefault();
                        }
                    }
                    using (var response = await Get(package, new Uri(package.Url), token).ConfigureAwait(false))
                    using (var input = await response.Content.ReadAsStreamAsync().ConfigureAwait(false))
                    using (var output = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None, 65536, true))
                    {
                        var watch = Stopwatch.StartNew();
                        await Copy(input, output, 100L * 1024 * 1024, response.Content.Headers.ContentLength, delegate(long bytes) {
                            if (progress != null && watch.ElapsedMilliseconds >= 200) { progress.Report(package.Name + " — " + (bytes / 1048576.0).ToString("F1") + " MB downloaded"); watch.Restart(); }
                        }, token).ConfigureAwait(false);
                    }
                    token.ThrowIfCancellationRequested();
                    if (progress != null) progress.Report("Checking " + package.Name + "…");
                    await Task.Run(() => Dependencies.VerifyFile(package, partial, checksum), token).ConfigureAwait(false);
                    token.ThrowIfCancellationRequested();
                    if (File.Exists(destination)) File.Replace(partial, destination, null); else File.Move(partial, destination);
                    return destination;
                }
                catch (OperationCanceledException)
                {
                    if (!cancellation.IsCancellationRequested) throw new IOException("The download timed out. Please retry.");
                    throw;
                }
                finally { if (File.Exists(partial)) File.Delete(partial); }
            }
        }
        public void Dispose() { client.Dispose(); }
    }
}
