// Coastline launcher — GPL-3.0-or-later.
using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace Coastline
{
    public static class ShaderPreparation
    {
        private const int StartupLibraryLimit = 12;
        private const int StartupLibraryDeadlineMs = 6000;

        public static string DescribeProgress(string line)
        {
            var scan = Regex.Match(line, @"^shader scan: files=(\d+) ready=(\d+) translated=(\d+) cached=(\d+) failed=(\d+) unreadable=(\d+) oversized=(\d+)(?: corrupt=(\d+))?(?: indexed=(\d+))?(?: bytes_read=(\d+))?(?: large_records=(\d+))?");
            if (scan.Success)
            {
                long bytes;
                string read = "";
                if (Int64.TryParse(scan.Groups[10].Value, NumberStyles.None, CultureInfo.InvariantCulture, out bytes) && bytes >= (1L << 20))
                    read = bytes >= (1L << 30)
                        ? " · " + (bytes / (double)(1L << 30)).ToString("0.0", CultureInfo.InvariantCulture) + " GiB read"
                        : " · " + (bytes >> 20).ToString(CultureInfo.InvariantCulture) + " MiB read";
                return "Scanning game files · " + scan.Groups[1].Value + " files · " + scan.Groups[2].Value
                    + " shaders ready (" + scan.Groups[3].Value + " new, " + scan.Groups[4].Value + " reused) · " + scan.Groups[5].Value
                    + " failed · " + scan.Groups[6].Value + " unreadable, " + scan.Groups[7].Value + " oversized files"
                    + (scan.Groups[8].Success && scan.Groups[8].Value != "0" ? " · " + scan.Groups[8].Value + " corrupt records" : "")
                    + (scan.Groups[9].Success && scan.Groups[9].Value != "0" ? " · " + scan.Groups[9].Value + " files reused from index" : "")
                    + (scan.Groups[11].Success && scan.Groups[11].Value != "0" ? " · " + scan.Groups[11].Value + " oversized records" : "") + read;
            }
            var critical = Regex.Match(line, @"^host pipeline library ready: (\d+) confirmed, (\d+) driver-only$");
            if (critical.Success)
                return "Critical pipelines ready · " + critical.Groups[1].Value + " confirmed in the library"
                    + (critical.Groups[2].Value != "0" ? " · " + critical.Groups[2].Value + " driver-only" : "");
            var start = Regex.Match(line, @"(\d+) to make, (\d+) processes");
            if (start.Success) return "Preparing " + start.Groups[1].Value + " recorded pipelines with " + start.Groups[2].Value + " workers…";
            var count = Regex.Match(line, @"^(\d+) of (\d+), (\d+) s");
            if (count.Success) return "Processed " + count.Groups[1].Value + " of " + count.Groups[2].Value + " recorded pipelines · " + count.Groups[3].Value + " seconds";
            var deferred = Regex.Match(line, @"^launch preparation: (\d+) stalled pipelines deferred");
            if (deferred.Success) return deferred.Groups[1].Value + " stalled pipelines deferred for retry";
            var summary = Regex.Match(line, @"^(\d+) prepared, (\d+) refused, (\d+) crashed; (\d+) of (\d+) processed");
            if (summary.Success) return "Pipeline pass · " + summary.Groups[1].Value + " prepared · " + summary.Groups[2].Value
                + " refused · " + summary.Groups[3].Value + " compiler crashes · " + summary.Groups[4].Value + " of " + summary.Groups[5].Value + " processed";
            return null; // Full diagnostics belong in the log, not the launcher.
        }
        public static bool HasCachedPipelines(ProcessStartInfo start, bool allDiscovered = false)
        {
            string cache = start.EnvironmentVariables["VICTORY_CACHE_DIR"];
            return !String.IsNullOrEmpty(cache) && File.Exists(Path.Combine(cache, "pipelines", "known-pipelines.bin"))
                && (allDiscovered || File.Exists(Path.Combine(cache, "pipelines", "early-pipelines.txt")));
        }

        public static async Task PrepareCriticalLibraryAsync(ProcessStartInfo start, string log, IProgress<string> progress, CancellationToken cancel)
        {
            cancel.ThrowIfCancellationRequested();
            if (start.EnvironmentVariables["VICTORY_HOST_LIBRARY_PREFLIGHT"] == "0" || !HasCachedPipelines(start)) return;
            string pipelines = Path.Combine(start.EnvironmentVariables["VICTORY_CACHE_DIR"], "pipelines");
            if (!File.Exists(Path.Combine(pipelines, "early-pipeline-stalls.txt")) && !File.Exists(Path.Combine(pipelines, "early-pipeline-order.txt"))) return;

            if (progress != null) progress.Report("Preparing critical scene pipelines…");
            // A separate process verifies saved host entries with this profile's
            // adapter and can be stopped before it delays an ordinary launch.
            using (var limited = CancellationTokenSource.CreateLinkedTokenSource(cancel))
            {
                limited.CancelAfter(StartupLibraryDeadlineMs);
                try
                {
                    int exit = await RunCommandAsync(start, "warm --host-library --critical --used --limit " + StartupLibraryLimit.ToString(CultureInfo.InvariantCulture) + " --jobs 1",
                        log + ".critical-library.log", progress, limited.Token).ConfigureAwait(false);
                    if (exit != 0 && progress != null) progress.Report("Continuing with the available pipeline cache…");
                }
                catch (OperationCanceledException)
                {
                    cancel.ThrowIfCancellationRequested();
                    if (progress != null) progress.Report("Continuing after the critical preparation deadline…");
                }
            }
            cancel.ThrowIfCancellationRequested();
        }

        // Reuse precisely the game's executable path, cache and shader options.
        // The driver's cache can differ between copies of the same executable.
        public static Task<int> RunAsync(ProcessStartInfo start, string log, IProgress<string> progress, CancellationToken cancel, bool allDiscovered = false, int workers = 2, bool launchPreparation = false)
        {
            return RunCommandAsync(start, "warm --jobs " + Preferences.ValidShaderWorkers(workers) + (allDiscovered ? "" : " --used")
                + GameTests.WarmLimitArgument(start) + (launchPreparation ? " --launch-preparation" : ""), log, progress, cancel);
        }

        // Scanning can find translations before a pipeline catalogue exists.
        // Use a separate process for each step so scan/compiler memory is freed
        // before pipeline warming. Do not invoke preload's retaining library step.
        public static async Task<int> RunDeepAsync(ProcessStartInfo scanStart, ProcessStartInfo warmStart, string log, IProgress<string> progress, CancellationToken cancel, int workers = 2, bool fullScan = false)
        {
            cancel.ThrowIfCancellationRequested();
            string gameDirectory = scanStart.EnvironmentVariables["VICTORY_GAME_DIR"];
            if (String.IsNullOrWhiteSpace(gameDirectory) || !Directory.Exists(gameDirectory))
                throw new DirectoryNotFoundException("Select an existing local game folder before scanning shaders.");
            if (progress != null) progress.Report("Step 1 of 2 · Scanning local game files for supported shaders…");
            int exit = await RunCommandAsync(scanStart, "shaders " + Engine.Quote(gameDirectory) + " --jobs " + Preferences.ValidShaderWorkers(workers) + (fullScan ? " --full-scan" : ""),
                log + ".scan.log", progress, cancel).ConfigureAwait(false);
            if (exit != 0) return exit;
            cancel.ThrowIfCancellationRequested();
            if (progress != null) progress.Report("Step 2 of 2 · Preparing all recorded shader pipelines…");
            return await RunAsync(warmStart, log + ".pipelines.log", progress, cancel, true, workers).ConfigureAwait(false);
        }

        private static Task<int> RunCommandAsync(ProcessStartInfo start, string arguments, string log, IProgress<string> progress, CancellationToken cancel)
        {
            start.Arguments = arguments;
            start.RedirectStandardOutput = true; start.RedirectStandardError = true;
            start.EnvironmentVariables["VICTORY_LOG_FILE"] = log + ".engine.log";
            return Task.Run(() => {
                cancel.ThrowIfCancellationRequested();
                using (var writer = new StreamWriter(log, false, Encoding.UTF8))
                using (var process = new Process { StartInfo = start })
                {
                    WriteStartDiagnostics(writer, start);
                    DataReceivedEventHandler save = delegate(object sender, DataReceivedEventArgs e) {
                        if (e.Data == null) return;
                        lock (writer) { writer.WriteLine(e.Data); writer.Flush(); }
                        string message = DescribeProgress(e.Data);
                        if (progress != null && message != null) progress.Report(message);
                    };
                    process.OutputDataReceived += save; process.ErrorDataReceived += save;
                    try { process.Start(); }
                    catch (System.ComponentModel.Win32Exception ex)
                    {
                        writer.WriteLine("Preparation process could not start: native error " + ex.NativeErrorCode + " · " + ex.Message);
                        writer.Flush();
                        throw;
                    }
                    process.BeginOutputReadLine(); process.BeginErrorReadLine();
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

        private static void WriteStartDiagnostics(TextWriter writer, ProcessStartInfo start)
        {
            string directory = String.IsNullOrEmpty(start.WorkingDirectory) ? Directory.GetCurrentDirectory() : start.WorkingDirectory;
            writer.WriteLine("Preparation executable: " + start.FileName);
            writer.WriteLine("Executable is a file: " + File.Exists(start.FileName));
            writer.WriteLine("Working directory: " + directory);
            writer.WriteLine("Working directory exists: " + Directory.Exists(directory));
            writer.WriteLine("Preparation command: " + start.Arguments);
            writer.WriteLine("Profile cache root: " + start.EnvironmentVariables["VICTORY_CACHE_DIR"]);
            writer.WriteLine("Shared shader cache: " + start.EnvironmentVariables["VICTORY_SHADER_CACHE_DIR"]);
            // The package's source identity is useful across repeat reports.
            // Never dump arbitrary metadata or inherited environment values.
            string commit = "not recorded";
            try
            {
                // The working directory holds the user's data. The package
                // identity lives one level above the packaged engine.
                string binaryDirectory = Path.GetDirectoryName(Path.GetFullPath(start.FileName));
                string packageDirectory = String.Equals(Path.GetFileName(binaryDirectory), "engine", StringComparison.OrdinalIgnoreCase)
                    ? Path.GetDirectoryName(binaryDirectory) : binaryDirectory;
                string info = Path.Combine(packageDirectory, "BUILD-INFO.txt");
                if (File.Exists(info))
                {
                    int lines = 0;
                    foreach (string line in File.ReadLines(info))
                    {
                        var match = Regex.Match(line.Trim(), @"^Source commit: ([0-9a-fA-F]{40})$");
                        if (match.Success) { commit = match.Groups[1].Value; break; }
                        if (++lines == 64) break;
                    }
                }
            }
            catch (IOException) { commit = "metadata unavailable"; }
            catch (UnauthorizedAccessException) { commit = "metadata unavailable"; }
            writer.WriteLine("Packaged source commit: " + commit);
            writer.Flush();
        }
    }
}
