// Coastline launcher — GPL-3.0-or-later.
using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace Coastline
{
    public static class ShaderPreparation
    {
        public static string DescribeProgress(string line)
        {
            var start = Regex.Match(line, @"(\d+) to make, (\d+) processes");
            if (start.Success) return "Preparing " + start.Groups[1].Value + " cached shaders with " + start.Groups[2].Value + " workers…";
            var count = Regex.Match(line, @"^(\d+) of (\d+), (\d+) s");
            if (count.Success) return "Prepared " + count.Groups[1].Value + " of " + count.Groups[2].Value + " cached shaders · " + count.Groups[3].Value + " seconds";
            return null; // Full diagnostics belong in the log, not the launcher.
        }
        public static bool HasCachedPipelines(ProcessStartInfo start, bool allDiscovered = false)
        {
            string cache = start.EnvironmentVariables["VICTORY_CACHE_DIR"];
            return !String.IsNullOrEmpty(cache) && File.Exists(Path.Combine(cache, "pipelines", "known-pipelines.bin"))
                && (allDiscovered || File.Exists(Path.Combine(cache, "pipelines", "early-pipelines.txt")));
        }

        // Reuse precisely the game's executable path, cache and shader options.
        // The driver's cache can differ between copies of the same executable.
        public static Task<int> RunAsync(ProcessStartInfo start, string log, IProgress<string> progress, CancellationToken cancel, bool allDiscovered = false)
        {
            start.Arguments = allDiscovered ? "warm --jobs 2" : "warm --jobs 2 --used";
            start.RedirectStandardOutput = true; start.RedirectStandardError = true;
            start.EnvironmentVariables["VICTORY_LOG_FILE"] = log + ".engine.log";
            return Task.Run(() => {
                cancel.ThrowIfCancellationRequested();
                using (var writer = new StreamWriter(log, false, Encoding.UTF8))
                using (var process = new Process { StartInfo = start })
                {
                    DataReceivedEventHandler save = delegate(object sender, DataReceivedEventArgs e) {
                        if (e.Data == null) return;
                        lock (writer) { writer.WriteLine(e.Data); writer.Flush(); }
                        string message = DescribeProgress(e.Data);
                        if (progress != null && message != null) progress.Report(message);
                    };
                    process.OutputDataReceived += save; process.ErrorDataReceived += save;
                    process.Start(); process.BeginOutputReadLine(); process.BeginErrorReadLine();
                    while (!process.WaitForExit(200))
                    {
                        if (!cancel.IsCancellationRequested) continue;
                        // warm starts compiler children. Kill this process tree only,
                        // keeping the parent handle open to retain its identity.
                        var stop = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "taskkill.exe"),
                            "/PID " + process.Id + " /T /F") { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true };
                        using (var killer = Process.Start(stop))
                        {
                            killer.BeginOutputReadLine(); killer.BeginErrorReadLine(); killer.WaitForExit();
                        }
                        if (!process.HasExited) process.Kill();
                        process.WaitForExit();
                        cancel.ThrowIfCancellationRequested();
                    }
                    process.WaitForExit(); // Drain redirected output before disposing the writer.
                    cancel.ThrowIfCancellationRequested();
                    return process.ExitCode;
                }
            });
        }
    }
}
