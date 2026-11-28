using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using Coastline;
internal static class LauncherTests
{
    private static int assertions;
    private static void Check(bool value, string reason) { assertions++; if (!value) throw new Exception(reason); }
    private static void Reject(Action action, string reason)
    {
        bool failed = false;
        try { action(); } catch (Exception) { failed = true; }
        Check(failed, reason);
    }
    private static Dictionary<string,string> ReadProbe(ProcessStartInfo info)
    {
        info.RedirectStandardOutput = true;
        using (var process = Process.Start(info))
        {
            string text = process.StandardOutput.ReadToEnd(); process.WaitForExit();
            Check(process.ExitCode == 0, "probe process failed");
            var result = new Dictionary<string,string>();
            foreach (string line in text.Split(new [] { '\r','\n' }, StringSplitOptions.RemoveEmptyEntries))
            {
                int split = line.IndexOf('='); string key = line.Substring(0,split), value = line.Substring(split+1);
                result[key] = key == "ARGCOUNT" ? value : Encoding.UTF8.GetString(Convert.FromBase64String(value));
            }
            return result;
        }
    }
    public static int Main(string[] args)
    {
        try
        {
            string root = Path.GetFullPath(args[0]); Directory.CreateDirectory(root);
            string probe = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "EngineProbe.exe");
            using (var active = Process.Start(new ProcessStartInfo(probe,"--wait") {UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true}))
            {
                try
                {
                    Check(active.StandardOutput.ReadLine() == "READY", "duplicate-process fixture startup");
                    Check(Engine.IsRunning(probe), "running engine was not detected");
                    Check(!Engine.IsRunning(Path.Combine(root,"other","EngineProbe.exe")), "unrelated engine path was mistaken for this package");
                }
                finally { if (!active.HasExited) { active.Kill(); active.WaitForExit(); } }
            }
            string gameDir = Path.Combine(root, "Game & apostrophe's space Ω"); Directory.CreateDirectory(gameDir);
            string game = Path.Combine(gameDir, Engine.ExpectedGame); File.Copy(probe, game, true);
            var p = new Preferences { Game=game };
            p.Save(root); var loaded = Preferences.Load(root);
            Check(loaded.Game == game && loaded.Resolution == "1080p" && loaded.LowMemory, "settings round trip");
            p.Resolution = "1440p"; p.Save(root);
            Check(Preferences.Load(root).Resolution == "1440p", "settings atomic replacement");
            Check(File.Exists(Path.Combine(root, "settings.xml.bak")), "settings backup");
            string malicious = Path.Combine(root, "bad-xml"); Directory.CreateDirectory(malicious);
            File.WriteAllText(Path.Combine(malicious, "settings.xml"), "<!DOCTYPE x [<!ENTITY e SYSTEM 'file:///not-read'>]><Coastline><Game>&e;</Game></Coastline>");
            Reject(() => Preferences.Load(malicious), "DTD was accepted");
            string old = Environment.GetEnvironmentVariable("VICTORY_KEYS");
            try
            {
                Environment.SetEnvironmentVariable("VICTORY_KEYS", "injected-key-sequence");
                var x = Engine.BuildStart(probe, p, root, true);
                var values = ReadProbe(x);
                Check(values["ARGCOUNT"] == "5", "title arguments split incorrectly");
                Check(values["ARG0"] == "run" && values["ARG1"] == game && values["ARG2"] == "--console" && values["ARG3"] == "series-x" && values["ARG4"] == "--execute", "1440p launch arguments");
                Check(values["VICTORY_NATIVE_1440P"] == "1", "1440p patch absent");
                Check(!values.ContainsKey("VICTORY_KEYS"), "ambient automation leaked into game");
                Check(values["VICTORY_DATA_DIR"] == Path.Combine(root,"data"), "save root changed");
                Check(values["VICTORY_HOME"] == root, "runtime home not isolated");
                Check(values["VICTORY_MENU_DLSS"] == "off" && !values.ContainsKey("VICTORY_DLSS"), "no-DLSS fallback");
                Check(values["VICTORY_FRAMEGEN"] == "0" && values["VICTORY_FIRSTLANE_PAIR"] == "0", "untested features enabled");
                Check(values["VICTORY_WINDOWS_BAR_MB"] == "4096", "low-memory profile differs");
                string xCache = values["VICTORY_CACHE_DIR"];
                p.Resolution = "1080p"; p.LowMemory = false;
                values = ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(values["ARG3"] == "series-s" && !values.ContainsKey("VICTORY_NATIVE_1440P"), "1080p profile");
                Check(values["VICTORY_CACHE_DIR"] != xCache && values["VICTORY_DATA_DIR"] == Path.Combine(root,"data"), "resolution must isolate caches and retain saves");
                Check(!values.ContainsKey("VICTORY_WINDOW_KB") && !values.ContainsKey("VICTORY_TEXTURE_KEEP"), "memory option ignored");
                string dlss = Path.Combine(root,"synthetic-dlss"); Directory.CreateDirectory(dlss);
                foreach (string name in new [] { "sl.interposer.dll", "sl.dlss.dll", "nvngx_dlss.dll" }) File.WriteAllText(Path.Combine(dlss,name), "synthetic fixture; never loaded");
                p.Streamline=dlss; p.LowMemory=true;
                values=ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(values["VICTORY_DLSS"] == "1" && values["VICTORY_DLSS_MODE"] == "quality" && values["VICTORY_STREAMLINE_PRESENT"] == "1", "DLSS setup");
                p.AutomaticDlss=false;
                values=ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(!values.ContainsKey("VICTORY_DLSS"), "explicit game upscaling ignored");
            }
            finally { Environment.SetEnvironmentVariable("VICTORY_KEYS",old); }
            string[] complex = { "", "a b", "one\"two", "trailing\\", "slash\\\"quote", "& | % ; $`", "非ASCII Ω" };
            var quoteInfo = new ProcessStartInfo(probe) { UseShellExecute=false,CreateNoWindow=true,Arguments=String.Join(" ",complex.Select(Engine.Quote)) };
            var quoted = ReadProbe(quoteInfo);
            for (int i=0;i<complex.Length;i++) Check(quoted["ARG"+i] == complex[i], "quote round trip " + i);
            Reject(()=>Engine.ValidateGame(Path.Combine(root,"missing.exe")),"missing title accepted");
            Reject(()=>Engine.ValidateGame(probe),"wrong title accepted");
            File.WriteAllText(game,"not a PE"); Reject(()=>Engine.ValidateGame(game),"invalid title accepted");
            File.Copy(probe,game,true);
            Reject(()=>Engine.BuildStart(Path.Combine(root,"missing-engine.exe"),p,root,false),"missing engine accepted");
            Console.WriteLine("PASS: " + assertions + " assertions; real child-process argument/environment checks, profile isolation, preference persistence, XML protection and validation.");
            return 0;
        }
        catch(Exception ex) { Console.Error.WriteLine(ex); return 1; }
    }
}
