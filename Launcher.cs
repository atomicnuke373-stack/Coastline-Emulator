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
        public static int ValidFps(int value) { return value >= 30 && value <= 240 ? value : 60; }
        public static int ValidShaderWorkers(int value) { return value == 1 || value == 2 || value == 4 ? value : 2; }
        public Preferences Copy() { return (Preferences)MemberwiseClone(); }
        public static Preferences Load(string root)
        {
            string path = Path.Combine(root, "settings.xml");
            if (!File.Exists(path)) return new Preferences();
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
                return p;
            }
        }
        public void Save(string root)
        {
            Directory.CreateDirectory(root);
            string path = Path.Combine(root, "settings.xml");
            string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
            var doc = new XDocument(new XElement("Coastline", new XAttribute("version", "1"),
                new XElement("Game", Game), new XElement("Streamline", Streamline), new XElement("Resolution", Resolution),
                new XElement("AutomaticDlss", AutomaticDlss ? "true" : "false"), new XElement("LowMemory", LowMemory ? "true" : "false"), new XElement("FpsLimit", ValidFps(FpsLimit)),
                new XElement("PrepareAllShaders", PrepareAllShaders ? "true" : "false"), new XElement("ShaderWorkers", ValidShaderWorkers(ShaderWorkers))));
            try
            {
                doc.Save(temp);
                if (File.Exists(path)) File.Replace(temp, path, path + ".bak");
                else File.Move(temp, path);
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }
    }

    public static class Engine
    {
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
        private static void ConfigureMouseKeyboard(ProcessStartInfo info, string profile, string root, bool createDirectories)
        {
            // The upstream play command reads this setting; Coastline launches run directly.
            // Import only this opt-in input setting, preserving Coastline's tested render preset.
            bool enabled = false;
            string menu = Path.Combine(profile, "settings.txt");
            if (File.Exists(menu))
                foreach (string line in File.ReadLines(menu))
                {
                    int split = line.IndexOf('=');
                    if (split >= 0 && line.Substring(0, split).Trim() == "VICTORY_MNK")
                        enabled = line.Substring(split + 1).Trim() == "1";
                }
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
            string logs = Path.Combine(root, "logs");
            if (createDirectories) foreach (string dir in new [] { root, data, cache, logs }) Directory.CreateDirectory(dir);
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
            env["VICTORY_MENU_FILE"] = Path.Combine(profile, "settings.txt");
            env["VICTORY_LOG"] = "warn";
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
            ConfigureMouseKeyboard(info, profile, root, createDirectories);
            return info;
        }
    }

    public sealed class Launcher
    {
        private Window window;
        private Preferences preferences;
        private Preferences draft;
        private readonly string root;
        private readonly string engine;
        private bool busy;
        private CancellationTokenSource setupCancellation;
        private CancellationTokenSource shaderCancellation;
        public Launcher(string root)
        {
            this.root = Path.GetFullPath(root);
            engine = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "engine", "victory.exe");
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
            try { preferences = Preferences.Load(root); }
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
            Control<Button>("About").Click += delegate {
                MessageBox.Show(window, "Coastline Emulator — rendering experimental build\n\nSunset launcher with original generated artwork.\nTexture and shader correctness changes on the 0.1.4 base.\nBuild and validation details: BUILD-INFO.txt and package-manifest.json\n\nGameplay validation is still required.\nMultiplayer is not implemented.\nNo game files are included.\n\nLicences, credits and corresponding source are included in the package.", "About Coastline", MessageBoxButton.OK, MessageBoxImage.Information);
            };
            window.Closing += delegate(object sender, System.ComponentModel.CancelEventArgs e) {
                if (busy) { e.Cancel = true; Text("SettingsStatus", shaderCancellation == null ? "Please wait for the current operation to finish." : "Cancel preparation first, then close Coastline."); Text("SetupStatus", "Wait for the current operation, or cancel the installer download first."); }
            };
            RefreshHome();
            if (error != null) Text("HomeStatus", error);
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
            draft = preferences.Copy();
            Control<TextBox>("GamePath").Text = draft.Game;
            Control<ComboBox>("Resolution").SelectedIndex = draft.Resolution == "1440p" ? 1 : 0;
            Control<ComboBox>("Upscaling").SelectedIndex = draft.AutomaticDlss ? 0 : 1;
            Control<CheckBox>("LowMemory").IsChecked = draft.LowMemory;
            Control<ComboBox>("ShaderCoverage").SelectedIndex = draft.PrepareAllShaders ? 0 : 1;
            int workers = Preferences.ValidShaderWorkers(draft.ShaderWorkers);
            Control<ComboBox>("ShaderWorkers").SelectedIndex = workers == 1 ? 0 : workers == 4 ? 2 : 1;
            Control<Slider>("FpsLimit").Value = Preferences.ValidFps(draft.FpsLimit);
            Text("FpsLimitLabel", Preferences.ValidFps(draft.FpsLimit).ToString(CultureInfo.InvariantCulture) + " FPS");
            Text("SettingsStatus", ""); RefreshDlss();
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
                if (!String.IsNullOrEmpty(draft.Game)) Engine.ValidateGame(draft.Game);
                draft.Resolution = Control<ComboBox>("Resolution").SelectedIndex == 1 ? "1440p" : "1080p";
                draft.AutomaticDlss = Control<ComboBox>("Upscaling").SelectedIndex == 0;
                draft.LowMemory = Control<CheckBox>("LowMemory").IsChecked == true;
                draft.FpsLimit = Preferences.ValidFps((int)Control<Slider>("FpsLimit").Value);
                draft.PrepareAllShaders = Control<ComboBox>("ShaderCoverage").SelectedIndex != 1;
                draft.ShaderWorkers = SelectedShaderWorkers();
                draft.Save(root); preferences = draft.Copy(); HideSettings(); Text("HomeStatus", "Settings saved.");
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
                if (!File.Exists(preferences.Game))
                {
                    string chosen = PickGame(); if (chosen == null) return;
                    preferences.Game = chosen; preferences.Save(root);
                }
                var info = Engine.BuildStart(engine, preferences, root, true);
                busy = true; Control<Button>("Settings").IsEnabled = false; Control<Button>("Setup").IsEnabled = false;
                if (ShaderPreparation.HasCachedPipelines(info, preferences.PrepareAllShaders))
                {
                    shaderCancellation = new CancellationTokenSource();
                    Text("PlayLabel", "Cancel preparation");
                    Text("HomeStatus", preferences.PrepareAllShaders
                        ? "Preparing all discovered shader pipelines before play. The first full pass can take a long time; completed compatible work is reused."
                        : "Preparing previously used shader pipelines before play. Completed compatible work is reused.");
                    string log = Path.Combine(root, "logs", "startup-preparation-" + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff") + ".log");
                    var progress = new Progress<string>(line => { if (shaderCancellation != null && !shaderCancellation.IsCancellationRequested) Text("HomeStatus", line); });
                    // RunAsync changes its arguments and output redirection. Keep the
                    // actual game's start information independent of the warm process.
                    int exit = await ShaderPreparation.RunAsync(Engine.BuildStart(engine, preferences, root, true), log, progress, shaderCancellation.Token, preferences.PrepareAllShaders, preferences.ShaderWorkers);
                    // A Cancel click can be queued after the worker's final
                    // check but before this UI continuation resumes.
                    shaderCancellation.Token.ThrowIfCancellationRequested();
                    if (exit != 0) throw new IOException("Shader preparation stopped (code " + exit + "). Open Settings → Open logs for details.");
                    shaderCancellation.Dispose(); shaderCancellation = null;
                }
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
                busy = false; Control<Button>("Play").IsEnabled = true; Control<Button>("Settings").IsEnabled = true; Control<Button>("Setup").IsEnabled = true;
                Text("PlayLabel", "Play story");
            }
        }
        private int SelectedShaderWorkers()
        {
            int selected = Control<ComboBox>("ShaderWorkers").SelectedIndex;
            return selected == 0 ? 1 : selected == 2 ? 4 : 2;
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
                selected.FpsLimit = Preferences.ValidFps((int)Control<Slider>("FpsLimit").Value);
                selected.ShaderWorkers = SelectedShaderWorkers();
                var start = Engine.BuildStart(engine, selected, root, true);
                if (!scanGameFiles && !ShaderPreparation.HasCachedPipelines(start, true)) { Text("SettingsStatus", "No recorded pipelines for this profile yet. Use Scan game files and prepare shaders, or play once to discover pipelines."); return; }
                busy = true; shaderCancellation = new CancellationTokenSource();
                foreach (string name in new [] { "DownloadDlss", "BrowseDlss", "BrowseGame", "Save", "Back" }) Control<Button>(name).IsEnabled = false;
                foreach (string name in new [] { "Resolution", "Upscaling", "LowMemory", "FpsLimit", "ShaderCoverage", "ShaderWorkers" }) Control<Control>(name).IsEnabled = false;
                Control<Button>(scanGameFiles ? "PrepareShaders" : "ScanShaders").IsEnabled = false;
                Control<Button>(scanGameFiles ? "ScanShaders" : "PrepareShaders").Content = "Cancel preparation";
                Text("SettingsStatus", (scanGameFiles ? "Scanning game files, then preparing recorded pipelines" : "Preparing all discovered shader pipelines")
                    + " with " + selected.ShaderWorkers + " workers. Cancel at any point to keep completed work.");
                string log = Path.Combine(root, "logs", (scanGameFiles ? "deep-shader-preparation-" : "shader-preparation-") + DateTime.Now.ToString("yyyyMMdd-HHmmss-fff"));
                var progress = new Progress<string>(line => { if (shaderCancellation != null && !shaderCancellation.IsCancellationRequested) Text("SettingsStatus", line); });
                int exit = scanGameFiles
                    ? await ShaderPreparation.RunDeepAsync(start, Engine.BuildStart(engine, selected, root, true), log, progress, shaderCancellation.Token, selected.ShaderWorkers)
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
                foreach (string name in new [] { "Resolution", "Upscaling", "LowMemory", "FpsLimit", "ShaderCoverage", "ShaderWorkers" }) Control<Control>(name).IsEnabled = true;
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
            try
            {
                string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Coastline");
                if (args.Length != 0)
                {
                    if (args.Length != 2 || args[0] != "--profile-dir" || !Path.IsPathRooted(args[1])) throw new ArgumentException("Usage: Coastline.exe [--profile-dir ABSOLUTE_PATH]");
                    root = Path.GetFullPath(args[1]);
                }
                using (var instance = new Mutex(false, "Local\\Coastline-Launcher"))
                {
                    bool acquired;
                    try { acquired = instance.WaitOne(0); } catch (AbandonedMutexException) { acquired = true; }
                    if (!acquired) { MessageBox.Show("Coastline is already open.", "Coastline"); return 1; }
                    try
                    {
                        var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
                        app.DispatcherUnhandledException += delegate(object sender, System.Windows.Threading.DispatcherUnhandledExceptionEventArgs e) {
                            MessageBox.Show(e.Exception.Message, "Coastline", MessageBoxButton.OK, MessageBoxImage.Error); e.Handled = true;
                        };
                        var launcher = new Launcher(root); return app.Run(launcher.Create());
                    }
                    finally { instance.ReleaseMutex(); }
                }
            }
            catch (Exception ex) { MessageBox.Show(ex.Message, "Coastline could not start", MessageBoxButton.OK, MessageBoxImage.Error); return 1; }
        }
    }
}
