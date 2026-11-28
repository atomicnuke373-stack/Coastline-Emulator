using System;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Coastline;

internal static class DependencyTests
{
    private static int checks;
    private static void Check(bool value, string message) { checks++; if (!value) throw new Exception(message); }
    private sealed class Transport : HttpMessageHandler
    {
        public Func<HttpRequestMessage, CancellationToken, Task<HttpResponseMessage>> Send;
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token) { return Send(request, token); }
    }
    private sealed class InterruptedStream : MemoryStream
    {
        private int reads;
        public InterruptedStream(byte[] bytes) : base(bytes) { }
        public override async Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken token)
        {
            if (reads++ == 0) return await base.ReadAsync(buffer, offset, Math.Min(count, 32), token);
            await Task.Delay(Timeout.Infinite, token); return 0;
        }
    }
    private sealed class StalledStream : MemoryStream
    {
        private readonly TaskCompletionSource<int> pending = new TaskCompletionSource<int>();
        private int reads;
        public StalledStream(byte[] bytes) : base(bytes) { }
        public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken token)
        {
            if (reads++ == 0) return base.ReadAsync(buffer, offset, Math.Min(count, 32), token);
            return pending.Task; // Simulates a .NET Framework response stream that ignores this token.
        }
        protected override void Dispose(bool disposing)
        { pending.TrySetException(new ObjectDisposedException("stalled response")); base.Dispose(disposing); }
    }
    private static HttpResponseMessage Bytes(byte[] bytes) { return new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent(bytes) }; }
    private static string Hash(byte[] bytes) { using (var sha = SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(bytes)).Replace("-", "").ToLowerInvariant(); }
    private static async Task Rejected(Func<Task> action, string message)
    {
        bool failed = false; try { await action(); } catch (Exception) { failed = true; } Check(failed, message);
    }
    private static async Task Run(string root)
    {
        Directory.CreateDirectory(root);
        byte[] fixture = File.ReadAllBytes(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "EngineProbe.exe"));
        string checksum = Hash(fixture);
        foreach (string url in new [] { "http://static.rust-lang.org/file", "https://static.rust-lang.org.evil.test/file", "https://user:password@static.rust-lang.org/file", "https://static.rust-lang.org:444/file", "file:///C:/file.exe", "https://github.com/game/game.exe" })
            Check(!Dependencies.AllowedDownload(Dependencies.Rust, new Uri(url)), "unapproved Rust download accepted: " + url);
        foreach (string url in new [] { "https://aka.ms/vc14/vc_redist.x64.exe", "https://download.visualstudio.microsoft.com/file.exe", "https://download.microsoft.com/file.exe" })
            Check(Dependencies.AllowedDownload(Dependencies.Runtime, new Uri(url)), "Microsoft CDN rejected");
        Check(!Dependencies.AllowedDownload(Dependencies.Runtime, new Uri(Dependencies.Rust.Url)), "cross-vendor download accepted");

        Func<HttpRequestMessage, CancellationToken, Task<HttpResponseMessage>> success = (request, token) => Task.FromResult(request.RequestUri.AbsolutePath.EndsWith(".sha256") ? Bytes(Encoding.ASCII.GetBytes(checksum + "  rustup-init.exe\n")) : Bytes(fixture));
        string successRoot = Path.Combine(root, "success");
        using (var downloader = new DependencyDownloader(new Transport { Send = success }))
        {
            string path = await downloader.DownloadAsync(Dependencies.Rust, successRoot, null, CancellationToken.None);
            Check(File.ReadAllBytes(path).SequenceEqual(fixture), "verified download differs");
            Check(!Directory.GetFiles(Dependencies.DownloadDirectory(successRoot), "*.partial").Any(), "partial remains after success");
            Check(await downloader.DownloadAsync(Dependencies.Rust, successRoot, null, CancellationToken.None) == path, "repeat download failed");
        }
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => Task.FromResult(request.RequestUri.AbsolutePath.EndsWith(".sha256") ? Bytes(Encoding.ASCII.GetBytes(new string('0', 64))) : Bytes(fixture)) }))
        {
            await Rejected(() => downloader.DownloadAsync(Dependencies.Rust, successRoot, null, CancellationToken.None), "bad checksum accepted");
            Check(File.ReadAllBytes(Path.Combine(Dependencies.DownloadDirectory(successRoot), "rustup-init.exe")).SequenceEqual(fixture), "failed retry replaced the previous verified file");
            Check(!Directory.GetFiles(Dependencies.DownloadDirectory(successRoot), "*.partial").Any(), "failed retry left partial");
        }
        int requests = 0;
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => {
            requests++; var response = new HttpResponseMessage(HttpStatusCode.Redirect); response.Headers.Location = new Uri("https://example.com/game.exe"); return Task.FromResult(response);
        } }))
        {
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "redirect"), null, CancellationToken.None), "external redirect followed");
            Check(requests == 1, "request reached an unapproved server");
        }
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => Task.FromResult(new HttpResponseMessage(HttpStatusCode.ServiceUnavailable)) }))
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "http-error"), null, CancellationToken.None), "HTTP failure accepted");
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => Task.FromResult(Bytes(Encoding.UTF8.GetBytes("<html>not an installer</html>"))) }))
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "html-error"), null, CancellationToken.None), "HTML saved as installer");
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => {
            var response = Bytes(fixture); response.Content.Headers.ContentLength = 101L * 1024 * 1024; return Task.FromResult(response);
        } }))
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "oversized"), null, CancellationToken.None), "oversized response accepted");
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => {
            var response = Bytes(fixture); response.Content.Headers.ContentLength = fixture.Length + 1; return Task.FromResult(response);
        } }))
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "truncated"), null, CancellationToken.None), "truncated response accepted");
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => Task.FromResult(Bytes(fixture)) }))
            await Rejected(() => downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "unsigned"), null, CancellationToken.None), "unsigned Microsoft installer accepted");

        string cancelledRoot = Path.Combine(root, "cancelled");
        using (var cancellation = new CancellationTokenSource())
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => {
            if (request.RequestUri.AbsolutePath.EndsWith(".sha256")) return Task.FromResult(Bytes(Encoding.ASCII.GetBytes(checksum)));
            cancellation.CancelAfter(100);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StreamContent(new InterruptedStream(fixture)) });
        } }))
        {
            bool cancelled = false;
            try { await downloader.DownloadAsync(Dependencies.Rust, cancelledRoot, null, cancellation.Token); } catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled, "mid-download cancellation not propagated");
            Check(!Directory.GetFiles(Dependencies.DownloadDirectory(cancelledRoot)).Any(), "cancelled download left files");
        }
        Dependencies.WriteInstructions(root);
        using (var cancellation = new CancellationTokenSource())
        using (var downloader = new DependencyDownloader(new Transport { Send = (request, token) => {
            cancellation.CancelAfter(100);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StreamContent(new StalledStream(fixture)) });
        } }))
        {
            var pending = downloader.DownloadAsync(Dependencies.Runtime, Path.Combine(root, "stalled"), null, cancellation.Token);
            Check(await Task.WhenAny(pending, Task.Delay(3000)) == pending, "cancellation did not interrupt a stalled response stream");
            bool cancelled = false; try { await pending; } catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled, "stalled read did not report cancellation");
        }
        string instructions = File.ReadAllText(Path.Combine(Dependencies.DownloadDirectory(root), "COASTLINE-SETUP.txt"));
        Check(instructions.Contains("1.98.1") && instructions.Contains("Desktop development with C++") && instructions.Contains("not needed to play"), "setup instructions do not describe required workflow");
        Check(!Directory.GetFiles(root, "*.partial", SearchOption.AllDirectories).Any(), "partial file left after an error");
        Console.WriteLine("PASS: " + checks + " dependency checks; official-host redirects, signatures, checksums, size limits, interrupted/cancelled downloads and preservation of completed files.");
    }
    public static int Main(string[] args)
    {
        try
        {
            if (args.Length == 2 && args[0] == "--download-official")
            {
                Dependencies.WriteInstructions(args[1]);
                using (var downloader = new DependencyDownloader())
                    foreach (var package in Dependencies.All)
                    {
                        string path = downloader.DownloadAsync(package, args[1], null, CancellationToken.None).GetAwaiter().GetResult();
                        Console.WriteLine(package.Name + " verified: " + new FileInfo(path).Length + " bytes, SHA256 " + Dependencies.HashFile(path));
                    }
                return 0;
            }
            Run(Path.GetFullPath(args[0])).GetAwaiter().GetResult(); return 0;
        }
        catch (Exception ex) { Console.Error.WriteLine(ex); return 1; }
    }
}
