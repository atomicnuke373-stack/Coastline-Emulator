using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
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
            Check(p.FpsLimit == 60, "new installs must start capped at 60 FPS");
            p.Save(root); var loaded = Preferences.Load(root);
            Check(loaded.Game == game && loaded.Resolution == "1080p" && loaded.LowMemory, "settings round trip");
            p.Resolution = "1440p"; p.Save(root);
            Check(Preferences.Load(root).Resolution == "1440p", "settings atomic replacement");
            Check(File.Exists(Path.Combine(root, "settings.xml.bak")), "settings backup");
            p.FpsLimit = 144; p.Save(root);
            Check(Preferences.Load(root).FpsLimit == 144, "custom FPS cap round trip");
            string migration = Path.Combine(root, "fps-migration"); Directory.CreateDirectory(migration);
            foreach (string setting in new [] { "", "<FpsLimit>0</FpsLimit>", "<FpsLimit>1000</FpsLimit>", "<FpsLimit>bad</FpsLimit>", "<FpsLimit>999999999999</FpsLimit>" })
            {
                File.WriteAllText(Path.Combine(migration,"settings.xml"), "<Coastline>"+setting+"</Coastline>");
                Check(Preferences.Load(migration).FpsLimit == 60, "legacy or invalid FPS must use safe default");
            }
            p.FpsLimit = 60;
            var warm = Engine.BuildStart(probe,p,root,true);
            Check(ShaderPreparation.DescribeProgress("83581 pipelines known, 0 made before (hash, GPU), 0 bad; 2785 to make, 2 processes") == "Preparing 2785 cached shaders with 2 workers…", "preparation status exposes diagnostics");
            Check(ShaderPreparation.DescribeProgress("1000 of 2785, 32 s") == "Prepared 1000 of 2785 cached shaders · 32 seconds", "preparation progress count");
            Check(ShaderPreparation.DescribeProgress("shader hash aabbcc failed") == null, "raw shader diagnostics shown in UI");
            Check(!ShaderPreparation.HasCachedPipelines(warm), "empty shader cache was prepared");
            string pipelineDir = Path.Combine(warm.EnvironmentVariables["VICTORY_CACHE_DIR"],"pipelines"); Directory.CreateDirectory(pipelineDir);
            File.WriteAllText(Path.Combine(pipelineDir,"known-pipelines.bin"),"synthetic fixture");
            Check(!ShaderPreparation.HasCachedPipelines(warm), "unused cache should not be prepared");
            Check(ShaderPreparation.HasCachedPipelines(warm,true), "full catalogue preparation requires used pipelines");
            File.WriteAllText(Path.Combine(pipelineDir,"early-pipelines.txt"),"synthetic fixture");
            Check(ShaderPreparation.HasCachedPipelines(warm), "recorded pipelines not detected");
            string warmLog=Path.Combine(root,"warm-probe.log");
            Check(ShaderPreparation.RunAsync(warm,warmLog,null,CancellationToken.None).GetAwaiter().GetResult()==0,"shader preparation process failed");
            string probeText=File.ReadAllText(warmLog);
            Check(probeText.Contains("ARGCOUNT=4") && probeText.Contains("ARG0="+Convert.ToBase64String(Encoding.UTF8.GetBytes("warm"))) && probeText.Contains("ARG3="+Convert.ToBase64String(Encoding.UTF8.GetBytes("--used"))),"preparation did not use warm --jobs 2 --used");
            var failedWarm=Engine.BuildStart(probe,p,root,true); failedWarm.EnvironmentVariables["VICTORY_TEST_WARM"]="fail";
            var allWarm=Engine.BuildStart(probe,p,root,true);
            string allLog=Path.Combine(root,"warm-all.log");
            Check(ShaderPreparation.RunAsync(allWarm,allLog,null,CancellationToken.None,true).GetAwaiter().GetResult()==0,"full catalogue process failed");
            Check(File.ReadAllText(allLog).Contains("ARGCOUNT=3") && !File.ReadAllText(allLog).Contains("ARG3="),"full catalogue was restricted to previously used pipelines");
            var playAfterWarm=Engine.BuildStart(probe,p,root,true);
            Check(playAfterWarm.Arguments.StartsWith("run ") && !playAfterWarm.RedirectStandardOutput,"warm leaked arguments/redirection into play");
            Check(playAfterWarm.EnvironmentVariables["VICTORY_FRAME_LOG"].EndsWith("-frames.csv"),"gameplay frame log missing");
            Check(ShaderPreparation.RunAsync(failedWarm,Path.Combine(root,"warm-failed.log"),null,CancellationToken.None).GetAwaiter().GetResult()==7,"preparation exit code was hidden");
            using(var cancel=new CancellationTokenSource())
            {
                string pidFile=Path.Combine(root,"warm-child.pid"); if(File.Exists(pidFile))File.Delete(pidFile);
                var cancelledWarm=Engine.BuildStart(probe,p,root,true);
                cancelledWarm.EnvironmentVariables["VICTORY_TEST_WARM"]="cancel"; cancelledWarm.EnvironmentVariables["VICTORY_TEST_CHILD_PID"]=pidFile;
                var task=ShaderPreparation.RunAsync(cancelledWarm,Path.Combine(root,"warm-cancelled.log"),null,cancel.Token);
                var timeout=Stopwatch.StartNew();
                while(!File.Exists(pidFile) && timeout.ElapsedMilliseconds<5000)Thread.Sleep(25);
                Check(File.Exists(pidFile),"compiler child fixture did not start");
                using(var child=Process.GetProcessById(Int32.Parse(File.ReadAllText(pidFile))))
                {
                    cancel.Cancel();
                    bool cancelled=false; try { task.GetAwaiter().GetResult(); } catch(OperationCanceledException) {cancelled=true;}
                    Check(cancelled,"preparation cancellation was ignored");
                    Check(child.WaitForExit(5000),"cancelling preparation left a compiler child running");
                }
            }
            string malicious = Path.Combine(root, "bad-xml"); Directory.CreateDirectory(malicious);
            File.WriteAllText(Path.Combine(malicious, "settings.xml"), "<!DOCTYPE x [<!ENTITY e SYSTEM 'file:///not-read'>]><Coastline><Game>&e;</Game></Coastline>");
            Reject(() => Preferences.Load(malicious), "DTD was accepted");
            string old = Environment.GetEnvironmentVariable("VICTORY_KEYS");
            string oldInterval = Environment.GetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS");
            try
            {
                Environment.SetEnvironmentVariable("VICTORY_KEYS", "injected-key-sequence");
                Environment.SetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS", "1");
                foreach (int cap in new [] { 30, 60, 144, 240, 1000 })
                {
                    p.FpsLimit = cap;
                    var capped = ReadProbe(Engine.BuildStart(probe,p,root,true));
                    int expected = cap == 1000 ? 60 : cap;
                    Check(capped["VICTORY_MENU_FPS"] == expected.ToString(), "FPS menu disagrees with selected cap");
                    Check(capped["VICTORY_FRAME_INTERVAL_US"] == ((int)Math.Ceiling(1000000.0/expected)).ToString(), "engine frame interval disagrees with selected cap");
                    Check(!capped.ContainsKey("VICTORY_FRAME_INTERVAL_MS"), "ambient interval overrides the cap or patches title timing");
                }
                p.FpsLimit = 60;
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
                Check(values["VICTORY_MNK"] == "0" && !values.ContainsKey("VICTORY_MNK_BINDINGS"), "new mouse controls must be opt-in");
                string menuFile = values["VICTORY_MENU_FILE"];
                string bindingsFile = Path.Combine(root,"bindings.ini");
                File.WriteAllText(menuFile,"VICTORY_MNK = 1\nVICTORY_FRAMEGEN=6\nVICTORY_MNK_BINDINGS=untrusted-path\n");
                values=ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(values["VICTORY_MNK"] == "1" && values["VICTORY_MNK_BINDINGS"] == bindingsFile,"saved F1 input toggle not applied to direct launch");
                Check(values["VICTORY_FRAMEGEN"] == "0", "F1 input import leaked unrelated renderer settings");
                Check(File.ReadAllText(bindingsFile).Contains("Sensitivity = 0.135"), "upstream bindings not installed");
                File.WriteAllText(bindingsFile,"Sensitivity = 0.250\nRT = Mouse1\n");
                Engine.BuildStart(probe,p,root,true);
                Check(File.ReadAllText(bindingsFile) == "Sensitivity = 0.250\nRT = Mouse1\n", "custom bindings overwritten");
                File.WriteAllText(menuFile,"VICTORY_MNK=1\nVICTORY_MNK=0\n");
                values=ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(values["VICTORY_MNK"] == "0" && !values.ContainsKey("VICTORY_MNK_BINDINGS"), "disabled input profile remained enabled");
                Check(File.Exists(bindingsFile), "disabling input removed the custom bindings");
            }
            finally { Environment.SetEnvironmentVariable("VICTORY_KEYS",old); Environment.SetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS",oldInterval); }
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
