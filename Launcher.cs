// Coastline launcher — GPL-3.0-or-later. No game assets or game code.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Globalization;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media.Imaging;
using System.Xml;
using System.Xml.Linq;
using Microsoft.Win32;

[assembly: AssemblyTitle("Coastline Emulator")]
[assembly: AssemblyProduct("Coastline Emulator")]
[assembly: AssemblyDescription("Coastline native Windows emulator launcher")]
[assembly: AssemblyVersion("0.1.4.0")]
[assembly: AssemblyFileVersion("0.1.4.0")]

namespace Coastline
{
    public sealed class Preferences
    {
        public string Game = "";
        public string Streamline = "";
        public string Resolution = "1080p";
        public bool AutomaticDlss = true;
        public bool LowMemory = true;
        public int FpsLimit = 60;
        public bool PrepareAllShaders = true;
        public int ShaderWorkers = 2;
        public bool? MouseKeyboard;
        public bool ShowFps = true;
        public bool ShowStats;
        public string Revision = Guid.NewGuid().ToString("N");
        public static int ValidFps(int value) { return value >= 30 && value <= 240 ? value : 60; }
        public static int ValidShaderWorkers(int value) { return value == 1 || value == 2 || value == 4 || value == 6 || value == 8 || value == 12 || value == 16 ? value : 2; }
        public Preferences Copy() { return (Preferences)MemberwiseClone(); }
        public static Preferences Load(string root)
        {
            string path = Path.Combine(root, "settings.xml");
            if (!File.Exists(path)) return new Preferences { Revision = "" };
            using (var reader = XmlReader.Create(path, new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null }))
            {
                var x = XDocument.Load(reader).Root;
                if (x == null || x.Name != "Coastline") throw new InvalidDataException("Unrecognised settings file.");
                var p = new Preferences();
                p.Game = (string)x.Element("Game") ?? "";
                p.Streamline = (string)x.Element("Streamline") ?? "";
                p.Resolution = (string)x.Element("Resolution") == "1440p" ? "1440p" : "1080p";
                p.AutomaticDlss = (string)x.Element("AutomaticDlss") != "false";
                p.LowMemory = (string)x.Element("LowMemory") != "false";
                int fps;
                p.FpsLimit = Int32.TryParse((string)x.Element("FpsLimit"), NumberStyles.Integer, CultureInfo.InvariantCulture, out fps) ? ValidFps(fps) : 60;
                p.PrepareAllShaders = (string)x.Element("PrepareAllShaders") != "false";
                int workers;
                p.ShaderWorkers = Int32.TryParse((string)x.Element("ShaderWorkers"), NumberStyles.Integer, CultureInfo.InvariantCulture, out workers) ? ValidShaderWorkers(workers) : 2;
                string mouse = (string)x.Element("MouseKeyboard");
                p.MouseKeyboard = mouse == "true" ? (bool?)true : mouse == "false" ? (bool?)false : null;
                p.ShowFps = (string)x.Element("ShowFps") != "false";
                p.ShowStats = (string)x.Element("ShowStats") == "true";
                string revision = (string)x.Element("Revision");
                p.Revision = MenuSettings.ValidToken(revision) ? revision : "";
                return p;
            }
        }
        public void Save(string root)
        {
            Directory.CreateDirectory(root);
            string path = Path.Combine(root, "settings.xml");
            string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
            string revision = Guid.NewGuid().ToString("N");
            bool mouse = Engine.MouseKeyboardEnabled(this, root);
            var doc = new XDocument(new XElement("Coastline", new XAttribute("version", "1"),
                new XElement("Game", Game), new XElement("Streamline", Streamline), new XElement("Resolution", Resolution),
                new XElement("AutomaticDlss", AutomaticDlss ? "true" : "false"), new XElement("LowMemory", LowMemory ? "true" : "false"), new XElement("FpsLimit", ValidFps(FpsLimit)),
                new XElement("PrepareAllShaders", PrepareAllShaders ? "true" : "false"), new XElement("ShaderWorkers", ValidShaderWorkers(ShaderWorkers)),
                new XElement("MouseKeyboard", mouse ? "true" : "false"), new XElement("ShowFps", ShowFps ? "true" : "false"),
                new XElement("ShowStats", ShowStats ? "true" : "false"), new XElement("Revision", revision)));
            try
            {
                doc.Save(temp);
                if (File.Exists(path)) File.Replace(temp, path, path + ".bak");
                else File.Move(temp, path);
                Revision = revision;
                MouseKeyboard = mouse;
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }
    }

    // A small, versioned allowlist joins the native F1 menu to settings.xml. The
    // revision and source profile bind a request to the settings used by that run.
    // Paths, renderer switches, executables and command lines are never imported.
    public static class MenuSettings
    {
        public static string FilePath(string root) { return Path.Combine(root, "menu-settings-v1.txt"); }
        public static bool ValidToken(string value)
        {
            Guid parsed;
            return value != null && value.Length == 32 && Guid.TryParseExact(value, "N", out parsed);
        }
        private static bool Flag(Dictionary<string,string> values, string name)
        {
            if (values[name] != "0" && values[name] != "1") throw new InvalidDataException("Invalid F1 setting: " + name);
            return values[name] == "1";
        }
        public static Preferences ReadPending(string root, Preferences current)
        {
            string path = FilePath(root);
            if (!File.Exists(path)) return null;
            if (new FileInfo(path).Length > 4096) throw new InvalidDataException("The F1 settings request is too large.");
            string[] lines = File.ReadAllLines(path);
            string[] keys = { "Revision", "Profile", "Resolution", "AutomaticDlss", "LowMemory", "FpsLimit", "MouseKeyboard", "ShowFps", "ShowStats" };
            if (lines.Length != keys.Length + 1 || lines[0] != "COASTLINE_MENU_V1") throw new InvalidDataException("Unrecognised F1 settings request.");
            var values = new Dictionary<string,string>(StringComparer.Ordinal);
            foreach (string line in lines.Skip(1))
            {
                int split = line.IndexOf('=');
                string key = split < 0 ? "" : line.Substring(0, split);
                if (!keys.Contains(key) || values.ContainsKey(key)) throw new InvalidDataException("Unsupported or repeated F1 setting.");
                values.Add(key, line.Substring(split + 1));
            }
            if (!ValidToken(values["Revision"]) || values["Revision"] != current.Revision || values["Profile"] != current.Resolution)
                throw new InvalidDataException("These F1 settings belong to an older session or a different profile. Your current settings have been kept.");
            if (values["Resolution"] != "1080p" && values["Resolution"] != "1440p") throw new InvalidDataException("Invalid F1 resolution.");
            int fps;
            if (!Int32.TryParse(values["FpsLimit"], NumberStyles.None, CultureInfo.InvariantCulture, out fps) || fps < 30 || fps > 240)
                throw new InvalidDataException("Invalid F1 frame rate limit.");
            var next = current.Copy();
            next.Resolution = values["Resolution"];
            next.AutomaticDlss = Flag(values, "AutomaticDlss"); next.LowMemory = Flag(values, "LowMemory"); next.FpsLimit = fps;
            next.MouseKeyboard = Flag(values, "MouseKeyboard"); next.ShowFps = Flag(values, "ShowFps"); next.ShowStats = Flag(values, "ShowStats");
            return next;
        }
        public static Preferences ApplyPending(string root)
        {
            var current = Preferences.Load(root);
            var next = ReadPending(root, current);
            if (next == null) return current;
            next.Save(root);
            File.Delete(FilePath(root));
            return next;
        }
        public static Preferences LoadForLauncher(string root, out string warning)
        {
            var current = Preferences.Load(root);
            warning = null;
            try { return ApplyPending(root); }
            catch (InvalidDataException ex)
            {
                // Keep invalid/stale requests for inspection without making them
                // a permanent barrier to opening or saving valid preferences.
                string path = FilePath(root);
                if (File.Exists(path)) File.Move(path, path + ".rejected-" + Guid.NewGuid().ToString("N"));
                warning = ex.Message;
                return current;
            }
        }
    }

    public sealed class RestartRequest
    {
        public string Root;
        public int ProcessId;
        public long Started;
        public string Revision;
        public string Token;
        public bool PrepareAll;
        public bool PreviousExited { get; internal set; }
        public string EventName { get { return "Local\\Coastline-Restart-" + Token; } }
        public static bool IsAbsolutePath(string value)
        {
            return !String.IsNullOrWhiteSpace(value) && Path.IsPathRooted(value)
                && String.Equals(Path.GetPathRoot(value), Path.GetPathRoot(Path.GetFullPath(value)), StringComparison.OrdinalIgnoreCase);
        }
        public static RestartRequest Parse(string[] args)
        {
            int pid; long started;
            if (args.Length != 8 || args[0] != "--profile-dir" || !IsAbsolutePath(args[1]) || args[2] != "--restart-engine"
                || !Int32.TryParse(args[3], NumberStyles.None, CultureInfo.InvariantCulture, out pid) || pid <= 0
                || !Int64.TryParse(args[4], NumberStyles.None, CultureInfo.InvariantCulture, out started) || started <= 0
                || !MenuSettings.ValidToken(args[5]) || !MenuSettings.ValidToken(args[6]) || (args[7] != "play" && args[7] != "all"))
                throw new ArgumentException("Invalid Coastline restart request.");
            return new RestartRequest { Root = Path.GetFullPath(args[1]), ProcessId = pid, Started = started, Revision = args[5], Token = args[6], PrepareAll = args[7] == "all" };
        }
    }

    public static class RestartHandoff
    {
        // The production caller supplies only its packaged engine path, never a
        // path from the command line. Keep the process handle open across the wait
        // so PID reuse cannot turn an exited engine into a different process.
        public static void WaitForPreviousExit(RestartRequest request, string expectedEngine, CancellationToken cancellation)
        {
            cancellation.ThrowIfCancellationRequested();
            var preferences = Preferences.Load(request.Root);
            if (preferences.Revision != request.Revision || MenuSettings.ReadPending(request.Root, preferences) == null)
                throw new InvalidDataException("The restart request no longer matches the saved settings.");
            using (var previous = Process.GetProcessById(request.ProcessId))
            {
                if (previous.Handle == IntPtr.Zero || previous.HasExited || previous.StartTime.ToUniversalTime().ToFileTimeUtc() != request.Started
                    || !String.Equals(Path.GetFullPath(previous.MainModule.FileName), Path.GetFullPath(expectedEngine), StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("The restart request does not match this package's running engine.");
                using (var ready = EventWaitHandle.OpenExisting(request.EventName))
                {
                    cancellation.ThrowIfCancellationRequested();
                    ready.Set();
                }
                var timeout = Stopwatch.StartNew();
                while (!previous.WaitForExit(100))
                {
                    cancellation.ThrowIfCancellationRequested();
                    if (timeout.Elapsed > TimeSpan.FromSeconds(30)) throw new TimeoutException("The previous game is still running. Coastline has not started another session.");
                }
                request.PreviousExited = true;
                cancellation.ThrowIfCancellationRequested();
            }
            // Recheck before any preference commit: another launcher may have
            // saved a newer revision while the engine was closing.
            preferences = Preferences.Load(request.Root);
            if (preferences.Revision != request.Revision || MenuSettings.ReadPending(request.Root, preferences) == null)
                throw new InvalidDataException("Settings changed during restart. Open Coastline again to review them.");
        }
    }

    public static class Engine
    {
        internal static readonly string PackagedExecutable = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "engine", "CoastlineEngine.exe");
        public const string ExpectedGame = "game_scarlett_master.exe";
        public static string Quote(string argument)
        {
            // Windows CommandLineToArgvW/CRT quoting, without a command shell.
            var result = new StringBuilder("\"");
            int slashes = 0;
            foreach (char c in argument)
            {
                if (c == '\\') { slashes++; continue; }
                if (c == '"') result.Append('\\', slashes * 2 + 1).Append('"');
                else result.Append('\\', slashes).Append(c);
                slashes = 0;
            }
            return result.Append('\\', slashes * 2).Append('"').ToString();
        }
        public static void ValidateGame(string path)
        {
            if (String.IsNullOrWhiteSpace(path) || !File.Exists(path)) throw new InvalidDataException("Choose your local game executable in Settings.");
            if (!String.Equals(Path.GetFileName(path), ExpectedGame, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("Select " + ExpectedGame + " from your game folder.");
            using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
            using (var reader = new BinaryReader(file))
            {
                if (file.Length < 64 || reader.ReadUInt16() != 0x5A4D) throw new InvalidDataException("That file is not a Windows executable.");
                file.Position = 60;
                uint offset = reader.ReadUInt32();
                if (offset > file.Length - 6) throw new InvalidDataException("The executable header is incomplete.");
                file.Position = offset;
                if (reader.ReadUInt32() != 0x00004550 || reader.ReadUInt16() != 0x8664)
                    throw new InvalidDataException("The selected game must be an x64 executable.");
            }
        }
        public static bool HasDlss(string path)
        {
            return !String.IsNullOrWhiteSpace(path) && File.Exists(Path.Combine(path, "sl.interposer.dll"))
                && File.Exists(Path.Combine(path, "sl.dlss.dll")) && File.Exists(Path.Combine(path, "nvngx_dlss.dll"));
        }
        public static bool IsRunning(string executable)
        {
            string expected = Path.GetFullPath(executable);
            foreach (var process in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(expected)))
            {
                using (process)
                {
                    try { if (!process.HasExited && String.Equals(process.MainModule.FileName, expected, StringComparison.OrdinalIgnoreCase)) return true; }
                    catch (System.ComponentModel.Win32Exception) { }
                    catch (InvalidOperationException) { }
                }
            }
            return false;
        }
        public static string FindDlss(Preferences p, string root)
        {
            string[] candidates = { p.Streamline, Path.Combine(root, "nvidia-sdk", "Streamline", "bin", "x64"),
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "victory", "nvidia-sdk", "Streamline", "bin", "x64") };
            return candidates.FirstOrDefault(HasDlss) ?? "";
        }
        public static ProcessStartInfo CleanStart(string executable, string root)
        {
            var info = new ProcessStartInfo(executable) { UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = root };
            foreach (string key in info.EnvironmentVariables.Keys.Cast<string>().ToArray())
                if (key.StartsWith("VICTORY_", StringComparison.OrdinalIgnoreCase)) info.EnvironmentVariables.Remove(key);
            info.EnvironmentVariables["VICTORY_HOME"] = root;
            return info;
        }
        public static bool MouseKeyboardEnabled(Preferences preferences, string root)
        {
            if (preferences.MouseKeyboard.HasValue) return preferences.MouseKeyboard.Value;
            // Migrate the one legacy setting Coastline used to honour. Other old
            // upstream settings never enter the supported preferences bridge.
            bool enabled = false;
            string profile = Path.Combine(root, "profiles", preferences.Resolution == "1440p" ? "1440p" : "1080p");
            string menu = Path.Combine(profile, "settings.txt");
            if (File.Exists(menu))
                foreach (string line in File.ReadLines(menu))
                {
                    int split = line.IndexOf('=');
                    if (split >= 0 && line.Substring(0, split).Trim() == "VICTORY_MNK")
                        enabled = line.Substring(split + 1).Trim() == "1";
                }
            return enabled;
        }
        private static void ConfigureMouseKeyboard(ProcessStartInfo info, Preferences preferences, string root, bool createDirectories)
        {
            bool enabled = MouseKeyboardEnabled(preferences, root);
            info.EnvironmentVariables["VICTORY_MNK"] = enabled ? "1" : "0";
            if (!enabled) return;
            string bindings = Path.Combine(root, "bindings.ini");
            if (createDirectories && !File.Exists(bindings))
            {
                using (var source = Assembly.GetExecutingAssembly().GetManifestResourceStream("Coastline.bindings"))
                using (var output = new FileStream(bindings, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    source.CopyTo(output);
            }
            info.EnvironmentVariables["VICTORY_MNK_BINDINGS"] = bindings;
        }
        public static ProcessStartInfo BuildStart(string executable, Preferences p, string root, bool createDirectories)
        {
            ValidateGame(p.Game);
            if (!File.Exists(executable)) throw new FileNotFoundException("The emulator is missing. Extract the whole Coastline ZIP before opening it.", executable);
            root = Path.GetFullPath(root);
            string profile = Path.Combine(root, "profiles", p.Resolution == "1440p" ? "1440p" : "1080p");
            string data = Path.Combine(root, "data");
            string cache = Path.Combine(profile, "cache");
            string shaderCache = Path.Combine(root, "cache", "shaders");
            string logs = Path.Combine(root, "logs");
            if (createDirectories) foreach (string dir in new [] { root, data, cache, shaderCache, logs }) Directory.CreateDirectory(dir);
            var info = CleanStart(executable, root);
            info.Arguments = "run " + Quote(Path.GetFullPath(p.Game)) + " --console " + (p.Resolution == "1440p" ? "series-x" : "series-s") + " --execute";
            var env = info.EnvironmentVariables;
            using (var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("Coastline.preset"))
            using (var reader = new StreamReader(stream))
            {
                string line;
                while ((line = reader.ReadLine()) != null)
                {
                    if (line.StartsWith("#") || line.Trim().Length == 0) continue;
                    int split = line.IndexOf('=');
                    if (split < 1 || !line.StartsWith("VICTORY_")) throw new InvalidDataException("Invalid embedded preset.");
                    env[line.Substring(0, split)] = line.Substring(split + 1);
                }
            }
            env["VICTORY_GAME_DIR"] = Path.GetDirectoryName(Path.GetFullPath(p.Game));
            env["VICTORY_DATA_DIR"] = data;
            env["VICTORY_CACHE_DIR"] = cache;
            env["VICTORY_SHADER_CACHE_DIR"] = shaderCache;
            env["VICTORY_MENU_FILE"] = MenuSettings.FilePath(root);
            env["VICTORY_COASTLINE_MENU"] = "1";
            env["VICTORY_COASTLINE_LAUNCHER"] = Assembly.GetExecutingAssembly().Location;
            env["VICTORY_COASTLINE_REVISION"] = p.Revision;
            env["VICTORY_COASTLINE_SESSION"] = Guid.NewGuid().ToString("N");
            env["VICTORY_COASTLINE_PROFILE"] = p.Resolution == "1440p" ? "1440p" : "1080p";
            env["VICTORY_COASTLINE_RESOLUTION"] = env["VICTORY_COASTLINE_PROFILE"];
            env["VICTORY_COASTLINE_DLSS"] = p.AutomaticDlss ? "1" : "0";
            env["VICTORY_COASTLINE_LOW_MEMORY"] = p.LowMemory ? "1" : "0";
            env["VICTORY_FPS_LINE"] = p.ShowFps ? "1" : "0";
            env["VICTORY_PANEL"] = p.ShowStats ? "1" : "0";
            env["VICTORY_LOG"] = "warn";
            env["VICTORY_WARM_STALL_COST"] = "1";
            string session = "engine-" + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff");
            env["VICTORY_LOG_FILE"] = Path.Combine(logs, session + ".log");
            env["VICTORY_FRAME_LOG"] = Path.Combine(logs, session + "-frames.csv");
            env["VICTORY_RENDER_HEALTH_LOG"] = Path.Combine(logs, session + "-render-health.csv");
            env["VICTORY_MENU_CONSOLE"] = p.Resolution == "1440p" ? "series-x" : "series-s";
            env["VICTORY_MENU_RES"] = "1440";
            env["VICTORY_MENU_FRAMEGEN"] = "0";
            int fpsLimit = Preferences.ValidFps(p.FpsLimit);
            env["VICTORY_MENU_FPS"] = fpsLimit.ToString(CultureInfo.InvariantCulture);
            env["VICTORY_FRAME_INTERVAL_US"] = ((int)Math.Ceiling(1000000.0 / fpsLimit)).ToString(CultureInfo.InvariantCulture);
            env["VICTORY_MENU_FG_TYPE"] = "auto";
            if (p.Resolution == "1440p") env["VICTORY_NATIVE_1440P"] = "1";
            if (p.LowMemory)
            {
                env["VICTORY_WINDOW_KB"] = "256"; env["VICTORY_WINDOW_TAILS"] = "1";
                env["VICTORY_TEXTURE_KEEP"] = "0"; env["VICTORY_WINDOWS_BAR_MB"] = "4096";
            }
            string dlss = p.AutomaticDlss ? FindDlss(p, root) : "";
            env["VICTORY_MENU_DLSS"] = dlss.Length == 0 ? "off" : "quality";
            if (dlss.Length != 0)
            {
                env["VICTORY_DLSS"] = "1"; env["VICTORY_DLSS_MODE"] = "quality";
                env["VICTORY_STREAMLINE_DIR"] = dlss; env["VICTORY_STREAMLINE_PRESENT"] = "1";
            }
            ConfigureMouseKeyboard(info, p, root, createDirectories);
            GameTests.Apply(info, root, logs, session, createDirectories);
            return info;
        }
        public static async Task PrepareForPlayAsync(ProcessStartInfo start, Preferences preferences, bool forceAll, string log, IProgress<string> progress, CancellationToken cancellation)
        {
            cancellation.ThrowIfCancellationRequested();
            bool all = forceAll || preferences.PrepareAllShaders;
            if (ShaderPreparation.HasCachedPipelines(start, all))
            {
                if (!forceAll) await ShaderPreparation.PrepareCriticalLibraryAsync(start, log, progress, cancellation);
                int exit = await ShaderPreparation.RunAsync(start, log, progress, cancellation, all, preferences.ShaderWorkers, launchPreparation: !forceAll);
                cancellation.ThrowIfCancellationRequested();
                if (exit != 0) throw new IOException("Shader preparation stopped (code " + exit + "). Open Settings → Open logs for details.");
            }
            cancellation.ThrowIfCancellationRequested();
        }
    }

    public sealed class Launcher
    {
        private Window window;
        private Preferences preferences;
        private Preferences draft;
        private readonly string root;
        private readonly string engine;
        private readonly bool restart;
        private readonly bool forceAllShaders;
        private bool busy;
        private CancellationTokenSource setupCancellation;
        private CancellationTokenSource shaderCancellation;
        private bool startWithoutRemainingShaders;
        public Launcher(string root, bool restart = false, bool forceAllShaders = false)
        {
            this.root = Path.GetFullPath(root);
            engine = Engine.PackagedExecutable;
            this.restart = restart;
            this.forceAllShaders = forceAllShaders;
        }
        private T Control<T>(string name) where T : FrameworkElement { return (T)window.FindName(name); }
        private void Text(string name, string text)
        {
            Control<TextBlock>(name).Text = text;
            if (name == "PlayLabel") System.Windows.Automation.AutomationProperties.SetName(Control<Button>("Play"), text);
        }
        public Window Create()
        {
            string error = null;
            try { preferences = Preferences.Load(root); if (!Engine.IsRunning(engine)) preferences = MenuSettings.LoadForLauncher(root, out error); }
            catch (Exception ex) { preferences = new Preferences(); error = "Settings could not be read; the existing file has been kept. " + ex.Message; }
            var assembly = Assembly.GetExecutingAssembly();
            using (var source = assembly.GetManifestResourceStream("Coastline.window")) window = (Window)XamlReader.Load(source);
            using (var artwork = assembly.GetManifestResourceStream("Coastline.sunset"))
            {
                var bitmap = new BitmapImage(); bitmap.BeginInit(); bitmap.CacheOption = BitmapCacheOption.OnLoad;
                bitmap.DecodePixelWidth = 1672; bitmap.StreamSource = artwork; bitmap.EndInit(); bitmap.Freeze();
                Control<Image>("Backdrop").Source = bitmap;
            }
            Control<Button>("Play").Click += async delegate { await Play(); };
            Control<Button>("PlayNow").Click += delegate {
                if (shaderCancellation == null || shaderCancellation.IsCancellationRequested) return;
                startWithoutRemainingShaders = true;
                Control<Button>("PlayNow").IsEnabled = false;
                Control<Button>("Play").IsEnabled = false;
                shaderCancellation.Cancel();
                Text("HomeStatus", "Stopping the remaining shader preparation…");
            };
            Control<Button>("Settings").Click += delegate { ShowSettings(); };
            Control<Button>("Setup").Click += delegate { ShowSetup(); };
            Control<Button>("SetupBack").Click += delegate { if (!busy) HideSetup(); };
            Control<Button>("SetupRefresh").Click += delegate { RefreshSetup(); };
            Control<Button>("SetupDownload").Click += async delegate { await DownloadDependencies(); };
            Control<Button>("SetupCancel").Click += delegate { if (setupCancellation != null) { setupCancellation.Cancel(); Text("SetupStatus", "Cancelling download…"); } };
            Control<Button>("SetupOpenDownloads").Click += delegate { OpenDependencyDownloads(); };
            Control<Button>("SetupDlss").Click += async delegate { await DownloadDlss(true); };
            Control<Button>("DriverPage").Click += delegate {
                try { Process.Start(new ProcessStartInfo("https://www.nvidia.com/en-us/drivers/") { UseShellExecute = true }); }
                catch (Exception ex) { Text("SetupStatus", "Could not open the NVIDIA website. " + ex.Message); }
            };
            Control<Button>("Back").Click += delegate { if (!busy) HideSettings(); };
            Control<Button>("Save").Click += delegate { SaveSettings(); };
            Control<Slider>("FpsLimit").ValueChanged += delegate { Text("FpsLimitLabel", ((int)Control<Slider>("FpsLimit").Value).ToString(CultureInfo.InvariantCulture) + " FPS"); };
            Control<Button>("BrowseGame").Click += delegate { BrowseGame(); };
            Control<Button>("BrowseDlss").Click += delegate { BrowseDlss(); };
            Control<Button>("DownloadDlss").Click += async delegate { await DownloadDlss(); };
            Control<Button>("PrepareShaders").Click += async delegate { await PrepareShaders(); };
            Control<Button>("ScanShaders").Click += async delegate { await PrepareShaders(true); };
            Control<Button>("OpenSaves").Click += delegate { OpenFolder("data"); };
            Control<Button>("OpenLogs").Click += delegate { OpenFolder("logs"); };
            Control<Button>("GameTests").Click += delegate {
                try
                {
                    string file = GameTests.CreateOrOpenPath(root);
                    Process.Start(new ProcessStartInfo("notepad.exe", Engine.Quote(file)) { UseShellExecute = false });
                    Text("SettingsStatus", "Saved game test options apply on the next launch.");
                }
                catch (Exception ex) { Text("SettingsStatus", ex.Message); }
            };
            Control<Button>("About").Click += delegate {
                MessageBox.Show(window, "Coastline — Preview 12\n\nBuild details are in BUILD-INFO.txt and package-manifest.json.\n\nGameplay validation is still required.\nMultiplayer is not implemented.\nNo game files are included.\n\nLicences, credits and corresponding source are included in the package.", "About Coastline", MessageBoxButton.OK, MessageBoxImage.Information);
            };
            window.Closing += delegate(object sender, System.ComponentModel.CancelEventArgs e) {
                if (busy) { e.Cancel = true; Text("SettingsStatus", shaderCancellation == null ? "Please wait for the current operation to finish." : "Cancel preparation first, then close Coastline."); Text("SetupStatus", "Wait for the current operation, or cancel the installer download first."); }
            };
            RefreshHome();
            if (error != null) Text("HomeStatus", error);
            if (restart && error == null) window.Loaded += async delegate { await Play(); };
            return window;
        }
        private void RefreshHome()
        {
            Text("HomeStatus", File.Exists(preferences.Game) ? "Your game is selected. Ready when you are." : "Choose your local game when you press Play.");
            Text("ResolutionStatus", preferences.Resolution + " · " + Preferences.ValidFps(preferences.FpsLimit) + " FPS cap · " + (preferences.AutomaticDlss && Engine.FindDlss(preferences, root).Length != 0 ? "DLSS Quality" : "Game upscaling"));
        }
        private void ShowSetup()
        {
            if (busy) return;
            RefreshSetup();
            Control<CheckBox>("SetupRuntime").IsChecked = Dependencies.RuntimeStatus().StartsWith("Not detected");
            Text("SetupStatus", "Choose the downloads you need.");
            Control<Grid>("MainSurface").Visibility = Visibility.Hidden;
            Control<Border>("SetupPanel").Visibility = Visibility.Visible;
            Control<CheckBox>("SetupRuntime").Focus();
        }
        private void HideSetup()
        {
            Control<Border>("SetupPanel").Visibility = Visibility.Collapsed;
            Control<Grid>("MainSurface").Visibility = Visibility.Visible;
            RefreshHome(); Control<Button>("Setup").Focus();
        }
        private void RefreshSetup()
        {
            Text("PlatformStatus", (Environment.OSVersion.Version.Build >= 22000 ? "Windows 11 detected. " : "This preview targets Windows 11 x64. ") + ".NET Framework is available. DirectX comes with Windows; keep your GPU driver current.");
            Text("RuntimeStatus", Dependencies.RuntimeStatus());
            Text("RustStatus", Dependencies.RustStatus());
            Text("SetupDlssStatus", Engine.FindDlss(preferences, root).Length == 0 ? "Not installed. Game upscaling works without it." : "DLSS files found. You can download a fresh copy if needed.");
            Control<Button>("SetupDlss").IsEnabled = !busy && File.Exists(engine);
            if (!File.Exists(engine)) Text("SetupDlssStatus", "Extract or build the emulator first to use its DLSS downloader.");
        }
        private void SetupBusy(bool active, bool cancellable)
        {
            busy = active;
            foreach (string name in new [] { "SetupBack", "SetupRefresh", "SetupDownload", "SetupDlss", "SetupOpenDownloads", "DriverPage" }) Control<Button>(name).IsEnabled = !active;
            foreach (string name in new [] { "SetupRuntime", "SetupRust", "SetupBuildTools" }) Control<CheckBox>(name).IsEnabled = !active;
            Control<Button>("SetupCancel").Visibility = active && cancellable ? Visibility.Visible : Visibility.Collapsed;
        }
        private void OpenDependencyDownloads()
        {
            try { Dependencies.WriteInstructions(root); Process.Start(new ProcessStartInfo(Dependencies.DownloadDirectory(root)) { UseShellExecute = true }); }
            catch (Exception ex) { Text("SetupStatus", ex.Message); }
        }
        private async Task DownloadDependencies()
        {
            if (busy) return;
            var selected = new List<DependencyPackage>();
            if (Control<CheckBox>("SetupRuntime").IsChecked == true) selected.Add(Dependencies.Runtime);
            if (Control<CheckBox>("SetupRust").IsChecked == true) selected.Add(Dependencies.Rust);
            if (Control<CheckBox>("SetupBuildTools").IsChecked == true) selected.Add(Dependencies.BuildTools);
            if (selected.Count == 0) { Text("SetupStatus", "Tick an installer above, or use Download DLSS for optional upscaling."); return; }
            SetupBusy(true, true); setupCancellation = new CancellationTokenSource(); int completed = 0;
            try
            {
                Dependencies.WriteInstructions(root);
                using (var downloader = new DependencyDownloader())
                {
                    var progress = new Progress<string>(message => Text("SetupStatus", message));
                    foreach (var package in selected)
                    {
                        Text("SetupStatus", "Downloading " + package.Name + "…");
                        await downloader.DownloadAsync(package, root, progress, setupCancellation.Token); completed++;
                    }
                }
                Text("SetupStatus", completed + " installer(s) downloaded and verified. Open downloads to install them and read the setup instructions.");
            }
            catch (OperationCanceledException) { Text("SetupStatus", "Cancelled. " + completed + " completed download(s) kept; incomplete files removed."); }
            catch (Exception ex) { Text("SetupStatus", "Download stopped. " + completed + " completed download(s) kept. " + ex.Message); }
            finally { setupCancellation.Dispose(); setupCancellation = null; SetupBusy(false, false); RefreshSetup(); }
        }
        private void ShowSettings()
        {
            if (busy) return;
            if (Engine.IsRunning(engine)) { Text("HomeStatus", "Close the game before editing launcher settings. F1 settings are saved for the next start."); return; }
            string warning;
            try { preferences = MenuSettings.LoadForLauncher(root, out warning); }
            catch (Exception ex) { Text("HomeStatus", ex.Message); return; }
            draft = preferences.Copy();
            Control<TextBox>("GamePath").Text = draft.Game;
            Control<ComboBox>("Resolution").SelectedIndex = draft.Resolution == "1440p" ? 1 : 0;
            Control<ComboBox>("Upscaling").SelectedIndex = draft.AutomaticDlss ? 0 : 1;
            Control<CheckBox>("LowMemory").IsChecked = draft.LowMemory;
            Control<CheckBox>("MouseKeyboard").IsChecked = Engine.MouseKeyboardEnabled(draft, root);
            Control<ComboBox>("ShaderCoverage").SelectedIndex = draft.PrepareAllShaders ? 0 : 1;
            string workers = Preferences.ValidShaderWorkers(draft.ShaderWorkers).ToString(CultureInfo.InvariantCulture);
            var workerOptions = Control<ComboBox>("ShaderWorkers");
            workerOptions.SelectedItem = workerOptions.Items.OfType<ComboBoxItem>().First(item => (string)item.Tag == workers);
            Control<Slider>("FpsLimit").Value = Preferences.ValidFps(draft.FpsLimit);
            Text("FpsLimitLabel", Preferences.ValidFps(draft.FpsLimit).ToString(CultureInfo.InvariantCulture) + " FPS");
            Text("SettingsStatus", warning ?? "Saved settings apply at the next start. F1 marks the FPS line and stats panel as live."); RefreshDlss();
            Control<Grid>("MainSurface").Visibility = Visibility.Hidden;
            Control<Border>("SettingsPanel").Visibility = Visibility.Visible;
            Control<Button>("BrowseGame").Focus();
        }
        private void HideSettings()
        {
            Control<Border>("SettingsPanel").Visibility = Visibility.Collapsed;
            Control<Grid>("MainSurface").Visibility = Visibility.Visible;
            RefreshHome(); Control<Button>("Settings").Focus();
        }
        private string PickGame()
        {
            var picker = new OpenFileDialog { Title = "Choose your local game executable", Filter = "Game executable|game_scarlett_master.exe|Executable files|*.exe", CheckFileExists = true, Multiselect = false };
            if (!String.IsNullOrEmpty(preferences.Game) && Directory.Exists(Path.GetDirectoryName(preferences.Game))) picker.InitialDirectory = Path.GetDirectoryName(preferences.Game);
            if (picker.ShowDialog(window) != true) return null;
            Engine.ValidateGame(picker.FileName); return Path.GetFullPath(picker.FileName);
        }
        private void BrowseGame()
        {
            try { string chosen = PickGame(); if (chosen != null) { draft.Game = chosen; Control<TextBox>("GamePath").Text = chosen; Text("SettingsStatus", "Game selected. Save settings to keep this choice."); } }
            catch (Exception ex) { Text("SettingsStatus", ex.Message); }
        }
        private void BrowseDlss()
        {
            var picker = new OpenFileDialog { Title = "Choose sl.interposer.dll in your NVIDIA DLSS folder", Filter = "NVIDIA Streamline|sl.interposer.dll", CheckFileExists = true };
            if (picker.ShowDialog(window) != true) return;
            string folder = Path.GetDirectoryName(picker.FileName);
            if (!Engine.HasDlss(folder)) { Text("SettingsStatus", "This folder needs sl.interposer.dll, sl.dlss.dll and nvngx_dlss.dll."); return; }
            draft.Streamline = folder; RefreshDlss(); Text("SettingsStatus", "DLSS files selected. Save settings to keep this choice.");
        }
        private void RefreshDlss()
        {
            Text("DlssStatus", Engine.FindDlss(draft, root).Length == 0 ? "Not installed. Game upscaling is available." : "DLSS files found. Automatic mode will request DLSS Quality.");
        }
        private void SaveSettings()
        {
            if (busy) return;
            try
            {
                if (Engine.IsRunning(engine)) throw new InvalidOperationException("Close the game before saving launcher settings. Your F1 changes are kept for the next start.");
                string warning;
                preferences = MenuSettings.LoadForLauncher(root, out warning);
                if (warning != null) { ShowSettings(); Text("SettingsStatus", warning); return; }
                if (draft.Revision != preferences.Revision) { ShowSettings(); Text("SettingsStatus", "F1 saved newer settings. Review them before saving your launcher edits."); return; }
                if (!String.IsNullOrEmpty(draft.Game)) Engine.ValidateGame(draft.Game);
                draft.Resolution = Control<ComboBox>("Resolution").SelectedIndex == 1 ? "1440p" : "1080p";
                draft.AutomaticDlss = Control<ComboBox>("Upscaling").SelectedIndex == 0;
                draft.LowMemory = Control<CheckBox>("LowMemory").IsChecked == true;
                draft.MouseKeyboard = Control<CheckBox>("MouseKeyboard").IsChecked == true;
                draft.FpsLimit = Preferences.ValidFps((int)Control<Slider>("FpsLimit").Value);
                draft.PrepareAllShaders = Control<ComboBox>("ShaderCoverage").SelectedIndex != 1;
                draft.ShaderWorkers = SelectedShaderWorkers();
                draft.Save(root); preferences = draft.Copy(); HideSettings(); Text("HomeStatus", "Settings saved for your next start.");
            }
            catch (Exception ex) { Text("SettingsStatus", ex.Message); }
        }
        private async Task Play()
        {
            if (busy && shaderCancellation != null) { shaderCancellation.Cancel(); Text("HomeStatus", "Stopping preparation…"); return; }
            if (busy) return;
            if (Engine.IsRunning(engine)) { Text("HomeStatus", "The emulator is already running. Close the game before starting another session."); return; }
            try
            {
                string warning;
                preferences = MenuSettings.LoadForLauncher(root, out warning);
                if (warning != null) { Text("HomeStatus", warning + " Review Settings, then press Play again."); return; }
                if (!File.Exists(preferences.Game))
                {
                    string chosen = PickGame(); if (chosen == null) return;
                    preferences.Game = chosen;
                }
                preferences.Save(root);
                var info = Engine.BuildStart(engine, preferences, root, true);
                busy = true; Control<Button>("Settings").IsEnabled = false; Control<Button>("Setup").IsEnabled = false;
                bool allShaders = forceAllShaders || preferences.PrepareAllShaders;
                if (ShaderPreparation.HasCachedPipelines(info, allShaders))
                {
                    startWithoutRemainingShaders = false;
                    shaderCancellation = new CancellationTokenSource();
                    Text("PlayLabel", "Cancel preparation");
                    Control<Button>("PlayNow").Visibility = Visibility.Visible;
                    Text("HomeStatus", allShaders
                        ? "Preparing all discovered shader pipelines before play. The first full pass can take a long time; completed compatible work is reused."
                        : "Preparing previously used shader pipelines before play. Completed compatible work is reused.");
                    string log = Path.Combine(root, "logs", "startup-preparation-" + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff") + ".log");
                    var progress = new Progress<string>(line => { if (shaderCancellation != null && !shaderCancellation.IsCancellationRequested) Text("HomeStatus", line); });
                    // RunAsync changes its arguments and output redirection. Keep the
                    // actual game's start information independent of the warm process.
                    try
                    {
                        await Engine.PrepareForPlayAsync(Engine.BuildStart(engine, preferences, root, true), preferences, forceAllShaders, log, progress, shaderCancellation.Token);
                        // A Cancel click can arrive before the UI continuation resumes.
                        shaderCancellation.Token.ThrowIfCancellationRequested();
                    }
                    catch (OperationCanceledException)
                    {
                        if (!startWithoutRemainingShaders) throw;
                    }
                    shaderCancellation.Dispose(); shaderCancellation = null;
                }
                Control<Button>("PlayNow").Visibility = Visibility.Collapsed;
                Control<Button>("Play").IsEnabled = false;
                Text("PlayLabel", "Starting…"); Text("HomeStatus", "Starting your game. Coastline will close to free memory.");
                using (var process = Process.Start(info))
                {
                    if (process == null) throw new IOException("Windows could not start the emulator.");
                    await Task.Delay(2000);
                    if (process.HasExited) throw new IOException("The emulator stopped during startup (code " + process.ExitCode + "). Open Settings → Open logs for details.");
                }
                busy = false;
                Application.Current.Shutdown();
            }
            catch (OperationCanceledException) { Text("HomeStatus", "Preparation cancelled. Completed work is kept; your game has not started."); }
            catch (Exception ex)
            {
                Text("HomeStatus", ex.Message);
            }
            finally
            {
                if (shaderCancellation != null) { shaderCancellation.Dispose(); shaderCancellation = null; }
                startWithoutRemainingShaders = false;
                Control<Button>("PlayNow").Visibility = Visibility.Collapsed;
                Control<Button>("PlayNow").IsEnabled = true;
                busy = false; Control<Button>("Play").IsEnabled = true; Control<Button>("Settings").IsEnabled = true; Control<Button>("Setup").IsEnabled = true;
                Text("PlayLabel", "Play story");
            }
        }
        private int SelectedShaderWorkers()
        {
            var selected = Control<ComboBox>("ShaderWorkers").SelectedItem as ComboBoxItem;
            int workers;
            return selected != null && Int32.TryParse((string)selected.Tag, out workers) ? Preferences.ValidShaderWorkers(workers) : 2;
        }
        private async Task PrepareShaders(bool scanGameFiles = false)
        {
            if (shaderCancellation != null) { shaderCancellation.Cancel(); Text("SettingsStatus", "Stopping shader preparation…"); return; }
            if (busy) return;
            if (Engine.IsRunning(engine)) { Text("SettingsStatus", "Close the game before preparing shaders."); return; }
            try
            {
                var selected = draft.Copy();
                selected.Resolution = Control<ComboBox>("Resolution").SelectedIndex == 1 ? "1440p" : "1080p";
                selected.AutomaticDlss = Control<ComboBox>("Upscaling").SelectedIndex == 0;
                selected.LowMemory = Control<CheckBox>("LowMemory").IsChecked == true;
                selected.MouseKeyboard = Control<CheckBox>("MouseKeyboard").IsChecked == true;
                selected.FpsLimit = Preferences.ValidFps((int)Control<Slider>("FpsLimit").Value);
                selected.ShaderWorkers = SelectedShaderWorkers();
                bool fullScan = Control<CheckBox>("FullShaderScan").IsChecked == true;
                var start = Engine.BuildStart(engine, selected, root, true);
                if (!scanGameFiles && !ShaderPreparation.HasCachedPipelines(start, true)) { Text("SettingsStatus", "No recorded pipelines for this profile yet. Use Scan game files and prepare shaders, or play once to discover pipelines."); return; }
                busy = true; shaderCancellation = new CancellationTokenSource();
                foreach (string name in new [] { "DownloadDlss", "BrowseDlss", "BrowseGame", "Save", "Back" }) Control<Button>(name).IsEnabled = false;
                foreach (string name in new [] { "Resolution", "Upscaling", "LowMemory", "MouseKeyboard", "FpsLimit", "ShaderCoverage", "ShaderWorkers", "FullShaderScan" }) Control<Control>(name).IsEnabled = false;
                Control<Button>(scanGameFiles ? "PrepareShaders" : "ScanShaders").IsEnabled = false;
                Control<Button>(scanGameFiles ? "ScanShaders" : "PrepareShaders").Content = "Cancel preparation";
                Text("SettingsStatus", (scanGameFiles ? "Scanning game files, then preparing recorded pipelines" : "Preparing all discovered shader pipelines")
                    + " with " + selected.ShaderWorkers + " workers. Cancel at any point to keep completed work.");
                string log = Path.Combine(root, "logs", (scanGameFiles ? "deep-shader-preparation-" : "shader-preparation-") + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff"));
                var progress = new Progress<string>(line => { if (shaderCancellation != null && !shaderCancellation.IsCancellationRequested) Text("SettingsStatus", line); });
                int exit = scanGameFiles
                    ? await ShaderPreparation.RunDeepAsync(start, Engine.BuildStart(engine, selected, root, true), log, progress, shaderCancellation.Token, selected.ShaderWorkers, fullScan)
                    : await ShaderPreparation.RunAsync(start, log + ".log", progress, shaderCancellation.Token, true, selected.ShaderWorkers);
                shaderCancellation.Token.ThrowIfCancellationRequested();
                if (exit != 0) throw new IOException("Shader preparation stopped (code " + exit + "). Open logs for details.");
                Text("SettingsStatus", "Preparation finished. Completed work is saved. Open logs for ready, failed or skipped counts; new scenes may still need shaders.");
            }
            catch (OperationCanceledException) { Text("SettingsStatus", "Preparation cancelled. Completed shader work is kept."); }
            catch (Exception ex) { Text("SettingsStatus", ex.Message); }
            finally
            {
                if (shaderCancellation != null) { shaderCancellation.Dispose(); shaderCancellation = null; }
                busy = false;
                foreach (string name in new [] { "DownloadDlss", "BrowseDlss", "BrowseGame", "Save", "Back" }) Control<Button>(name).IsEnabled = true;
                foreach (string name in new [] { "Resolution", "Upscaling", "LowMemory", "MouseKeyboard", "FpsLimit", "ShaderCoverage", "ShaderWorkers", "FullShaderScan" }) Control<Control>(name).IsEnabled = true;
                Control<Button>("PrepareShaders").IsEnabled = true;
                Control<Button>("ScanShaders").IsEnabled = true;
                Control<Button>("PrepareShaders").Content = "Prepare all discovered shaders";
                Control<Button>("ScanShaders").Content = "Scan game files and prepare shaders";
            }
        }
        private async Task DownloadDlss(bool fromSetup = false)
        {
            if (busy) return;
            string status = fromSetup ? "SetupStatus" : "SettingsStatus";
            if (Engine.IsRunning(engine)) { Text(status, "Close the game before changing its NVIDIA files."); return; }
            if (!File.Exists(engine)) { Text(status, "Extract the whole Coastline ZIP first; the emulator is missing."); return; }
            busy = true;
            if (fromSetup) SetupBusy(true, false);
            foreach (string name in new [] { "DownloadDlss", "BrowseDlss", "BrowseGame", "Save", "Back" }) Control<Button>(name).IsEnabled = false;
            Text(status, "Downloading NVIDIA's DLSS files…");
            try
            {
                Directory.CreateDirectory(root); Directory.CreateDirectory(Path.Combine(root, "logs"));
                string log = Path.Combine(root, "logs", "dlss-setup-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + ".log");
                int exit = await Task.Run(() => {
                    var info = Engine.CleanStart(engine, root); info.Arguments = "get-dlss"; info.RedirectStandardOutput = true; info.RedirectStandardError = true;
                    using (var writer = new StreamWriter(log, false, Encoding.UTF8))
                    using (var process = new Process { StartInfo = info })
                    {
                        DataReceivedEventHandler save = delegate(object sender, DataReceivedEventArgs e) { if (e.Data != null) lock (writer) { writer.WriteLine(e.Data); writer.Flush(); } };
                        process.OutputDataReceived += save; process.ErrorDataReceived += save;
                        process.Start(); process.BeginOutputReadLine(); process.BeginErrorReadLine(); process.WaitForExit(); return process.ExitCode;
                    }
                });
                if (exit != 0 || Engine.FindDlss(fromSetup ? preferences : draft, root).Length == 0) throw new IOException("Download did not complete. Open logs in Settings for details, or use existing DLSS files.");
                if (!fromSetup) RefreshDlss(); Text(status, "DLSS support is ready.");
            }
            catch (Exception ex) { Text(status, ex.Message); }
            finally
            {
                busy = false;
                if (fromSetup) { SetupBusy(false, false); RefreshSetup(); }
                foreach (string name in new [] { "DownloadDlss", "BrowseDlss", "BrowseGame", "Save", "Back" }) Control<Button>(name).IsEnabled = true;
            }
        }
        private void OpenFolder(string child)
        {
            try { string path = Path.Combine(root, child); Directory.CreateDirectory(path); Process.Start(new ProcessStartInfo(path) { UseShellExecute = true }); }
            catch (Exception ex) { Text("SettingsStatus", ex.Message); }
        }
    }

    internal static class Program
    {
        [STAThread]
        public static int Main(string[] args)
        {
            bool handoff = args.Contains("--restart-engine");
            RestartRequest request = null;
            try
            {
                string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Coastline");
                request = handoff ? RestartRequest.Parse(args) : null;
                if (request != null) root = request.Root;
                else if (args.Length != 0)
                {
                    if (args.Length != 2 || args[0] != "--profile-dir" || !RestartRequest.IsAbsolutePath(args[1])) throw new ArgumentException("Usage: Coastline.exe [--profile-dir ABSOLUTE_PATH]");
                    root = Path.GetFullPath(args[1]);
                }
                using (var instance = new Mutex(false, "Local\\Coastline-Launcher"))
                {
                    bool acquired;
                    try { acquired = instance.WaitOne(0); } catch (AbandonedMutexException) { acquired = true; }
                    if (!acquired) { if (!handoff) MessageBox.Show("Coastline is already open.", "Coastline"); return 1; }
                    try
                    {
                        if (request != null)
                        {
                            RestartHandoff.WaitForPreviousExit(request, Engine.PackagedExecutable, CancellationToken.None);
                            MenuSettings.ApplyPending(root);
                        }
                        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
                        app.DispatcherUnhandledException += delegate(object sender, System.Windows.Threading.DispatcherUnhandledExceptionEventArgs e) {
                            MessageBox.Show(e.Exception.Message, "Coastline", MessageBoxButton.OK, MessageBoxImage.Error); e.Handled = true;
                        };
                        var launcher = new Launcher(root, request != null, request != null && request.PrepareAll); return app.Run(launcher.Create());
                    }
                    finally { instance.ReleaseMutex(); }
                }
            }
            catch (Exception ex) { if (handoff && (request == null || !request.PreviousExited)) Console.Error.WriteLine(ex.Message); else MessageBox.Show(ex.Message, "Coastline could not start", MessageBoxButton.OK, MessageBoxImage.Error); return 1; }
        }
    }
}
