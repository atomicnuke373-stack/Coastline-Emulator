using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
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
            return DecodeProbe(text);
        }
    }
    private static Dictionary<string,string> DecodeProbe(string text)
    {
        var result = new Dictionary<string,string>();
        foreach (string line in text.Split(new [] { '\r','\n' }, StringSplitOptions.RemoveEmptyEntries))
        {
            int split = line.IndexOf('=');
            if (split < 1) continue;
            string key = line.Substring(0,split), value = line.Substring(split+1);
            if (key == "ARGCOUNT") result[key] = value;
            else if (key.StartsWith("ARG") || key.StartsWith("VICTORY_")) result[key] = Encoding.UTF8.GetString(Convert.FromBase64String(value));
        }
        return result;
    }
    private static void CheckCancelledChildren(Task<int> task, CancellationTokenSource cancel, string pidFile)
    {
        var children = new List<Process>();
        try
        {
            var timeout = Stopwatch.StartNew();
            while (!File.Exists(pidFile) && timeout.ElapsedMilliseconds < 5000) Thread.Sleep(25);
            Check(File.Exists(pidFile), "compiler child fixture did not start");
            foreach (string id in File.ReadAllLines(pidFile)) children.Add(Process.GetProcessById(Int32.Parse(id)));
            Check(children.Count == 2, "cancellation fixture must exercise multiple compiler children");
            cancel.Cancel();
            bool cancelled = false;
            try { task.GetAwaiter().GetResult(); } catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled, "preparation cancellation was ignored");
            foreach (var child in children) Check(child.WaitForExit(5000), "cancelling preparation left a compiler child running");
        }
        finally
        {
            cancel.Cancel();
            foreach (var child in children)
            {
                if (!child.HasExited) { child.Kill(); child.WaitForExit(); }
                child.Dispose();
            }
            try { task.Wait(10000); } catch (AggregateException) { }
        }
    }
    private static ProcessStartInfo DeepProbe(string probe, Preferences p, string root, string trace)
    {
        var info = Engine.BuildStart(probe,p,root,true);
        info.EnvironmentVariables["VICTORY_TEST_TRACE"] = trace;
        return info;
    }
    private static void CheckCriticalLibraryPreparation(string probe, Preferences p, string root)
    {
        string fixture = Path.Combine(root, "critical-library");
        string trace = Path.Combine(fixture, "stages.txt");
        var start = DeepProbe(probe,p,fixture,trace);
        string pipelines = Path.Combine(start.EnvironmentVariables["VICTORY_CACHE_DIR"], "pipelines");
        Directory.CreateDirectory(pipelines);
        File.WriteAllText(Path.Combine(pipelines,"known-pipelines.bin"), "synthetic fixture");
        File.WriteAllText(Path.Combine(pipelines,"early-pipelines.txt"), "synthetic fixture");
        string log = Path.Combine(fixture,"no-scene-hint.log");
        Engine.PrepareForPlayAsync(start,p,false,log,null,CancellationToken.None).GetAwaiter().GetResult();
        Check(File.ReadAllLines(trace).SequenceEqual(new [] { "warm:start", "warm:end" }), "unlearned profile ran a library pass");

        File.WriteAllText(Path.Combine(pipelines,"early-pipeline-stalls.txt"), "synthetic fixture");
        File.Delete(trace);
        log = Path.Combine(fixture,"learned.log");
        Engine.PrepareForPlayAsync(DeepProbe(probe,p,fixture,trace),p,false,log,null,CancellationToken.None).GetAwaiter().GetResult();
        var args = DecodeProbe(File.ReadAllText(log + ".critical-library.log"));
        Check(args["ARGCOUNT"] == "8" && args["ARG0"] == "warm" && args["ARG1"] == "--host-library"
            && args["ARG2"] == "--critical" && args["ARG3"] == "--used" && args["ARG4"] == "--limit" && args["ARG5"] == "12"
            && args["ARG6"] == "--jobs" && args["ARG7"] == "1", "library pass was not bounded and learned-only");
        Check(args["VICTORY_CACHE_DIR"] == start.EnvironmentVariables["VICTORY_CACHE_DIR"]
            && args["VICTORY_SHADER_CACHE_DIR"] == start.EnvironmentVariables["VICTORY_SHADER_CACHE_DIR"], "library pass selected a different cache");
        Check(File.ReadAllLines(trace).SequenceEqual(new [] { "host-library:start", "host-library:end", "warm:start", "warm:end" }), "ordinary driver warming did not follow library preparation");

        foreach (string mode in new [] { "fail", "hold" })
        {
            File.Delete(trace);
            var unavailable = DeepProbe(probe,p,fixture,trace);
            unavailable.EnvironmentVariables["VICTORY_TEST_HOST_LIBRARY"] = mode;
            var timer = Stopwatch.StartNew();
            Engine.PrepareForPlayAsync(unavailable,p,false,Path.Combine(fixture,mode + ".log"),null,CancellationToken.None).GetAwaiter().GetResult();
            Check(File.ReadAllLines(trace).SequenceEqual(new [] { "host-library:start", "warm:start", "warm:end" }), "partial or stalled library stopped normal preparation");
            if (mode == "hold") Check(timer.ElapsedMilliseconds < 16000, "the six-second library deadline did not stop the stalled host");
        }

        File.Delete(trace);
        var disabled = DeepProbe(probe,p,fixture,trace);
        disabled.EnvironmentVariables["VICTORY_HOST_LIBRARY_PREFLIGHT"] = "0";
        Engine.PrepareForPlayAsync(disabled,p,false,Path.Combine(fixture,"disabled.log"),null,CancellationToken.None).GetAwaiter().GetResult();
        Check(File.ReadAllLines(trace).SequenceEqual(new [] { "warm:start", "warm:end" }), "library rollback switch was ignored");
    }
    private static void CheckPreparationDiagnostics(string probe, Preferences p, string root)
    {
        string fixture = Path.Combine(root, "worker launch diagnostics Ω");
        string package = Path.Combine(fixture, "package");
        string engineDirectory = Path.Combine(package, "engine");
        string data = Path.Combine(fixture, "persistent data");
        Directory.CreateDirectory(engineDirectory);
        Directory.CreateDirectory(data);
        string engine = Path.Combine(engineDirectory, "victory.exe");
        File.Copy(probe, engine, true);
        string commit = new string('a',40);
        File.WriteAllText(Path.Combine(package,"BUILD-INFO.txt"), "COASTLINE TEST FIXTURE\nSource commit: " + commit + "\n");
        File.WriteAllText(Path.Combine(data,"BUILD-INFO.txt"), "Source commit: " + new string('b',40) + "\n");
        string log = Path.Combine(fixture,"success.log");
        var start = Engine.BuildStart(engine,p,data,true);
        start.EnvironmentVariables["COASTLINE_TEST_PRIVATE"] = "private fixture value must not be logged";
        Check(ShaderPreparation.RunAsync(start,log,null,CancellationToken.None,true,2).GetAwaiter().GetResult() == 0, "diagnostic fixture did not start from a Unicode package path");
        string text = File.ReadAllText(log);
        Check(text.Contains("Preparation executable: " + engine) && text.Contains("Executable is a file: True"), "worker diagnostics lost the actual executable identity");
        Check(text.Contains("Working directory: " + data) && text.Contains("Working directory exists: True"), "worker diagnostics lost the actual persistent working directory");
        Check(text.Contains("Packaged source commit: " + commit), "source identity was read from the working directory instead of the actual package");
        Check(!text.Contains("private fixture value must not be logged"), "worker diagnostics dumped an unrelated inherited environment value");
        foreach (bool missingExecutable in new [] { true, false })
        {
            var invalid = Engine.BuildStart(engine,p,data,true);
            string missing = Path.Combine(fixture,missingExecutable ? "missing-worker.exe" : "missing-working-directory");
            if (missingExecutable) invalid.FileName = missing;
            else invalid.WorkingDirectory = missing;
            string failedLog = Path.Combine(fixture,missingExecutable ? "missing-worker.log" : "missing-directory.log");
            bool rejected = false;
            try { ShaderPreparation.RunAsync(invalid,failedLog,null,CancellationToken.None,true,4).GetAwaiter().GetResult(); }
            catch (System.ComponentModel.Win32Exception ex) { rejected = ex.NativeErrorCode != 0; }
            Check(rejected, "worker launch failure did not retain its native Windows error");
            string failure = File.ReadAllText(failedLog);
            Check(failure.Contains(missing) && failure.Contains(missingExecutable ? "Executable is a file: False" : "Working directory exists: False"), "worker launch log did not identify the missing path");
            Check(failure.Contains("Preparation process could not start: native error "), "worker launch log omitted the native error code");
        }
        Console.WriteLine("Coastline preparation launch diagnostics regression scenarios passed");
    }
    private static void CheckDeepPreparation(string probe, Preferences p, string root, string gameDir)
    {
        string deepRoot = Path.Combine(root,"deep-preparation");
        string trace = Path.Combine(deepRoot,"success.trace");
        var scan = DeepProbe(probe,p,deepRoot,trace);
        var warm = DeepProbe(probe,p,deepRoot,trace);
        Check(!ShaderPreparation.HasCachedPipelines(warm,true), "deep preparation fixture must start without a recorded catalogue");
        string log = Path.Combine(deepRoot,"success.log");
        Check(ShaderPreparation.RunDeepAsync(scan,warm,log,null,CancellationToken.None,4).GetAwaiter().GetResult() == 0, "deep preparation failed without an existing catalogue");
        Check(File.ReadAllLines(trace).SequenceEqual(new [] { "shaders:start", "shaders:end", "warm:start", "warm:end" }), "deep preparation did not finish the scan before warming pipelines");
        var scanned = DecodeProbe(File.ReadAllText(log + ".scan.log"));
        var warmed = DecodeProbe(File.ReadAllText(log + ".pipelines.log"));
        Check(scanned["ARGCOUNT"] == "4" && scanned["ARG0"] == "shaders" && scanned["ARG1"] == gameDir && scanned["ARG2"] == "--jobs" && scanned["ARG3"] == "4", "deep scan did not pass the explicit game folder and selected workers as separate arguments");
        Check(warmed["ARGCOUNT"] == "3" && warmed["ARG0"] == "warm" && warmed["ARG1"] == "--jobs" && warmed["ARG2"] == "4", "deep preparation did not warm the full catalogue after scanning");
        string fullLog = Path.Combine(deepRoot,"full.log");
        string fullTrace = Path.Combine(deepRoot,"full.trace");
        Check(ShaderPreparation.RunDeepAsync(DeepProbe(probe,p,deepRoot,fullTrace),DeepProbe(probe,p,deepRoot,fullTrace),fullLog,null,CancellationToken.None,16,true).GetAwaiter().GetResult() == 0, "forced full scan failed");
        var full = DecodeProbe(File.ReadAllText(fullLog + ".scan.log"));
        var fullWarm = DecodeProbe(File.ReadAllText(fullLog + ".pipelines.log"));
        Check(full["ARGCOUNT"] == "5" && full["ARG3"] == "16" && full["ARG4"] == "--full-scan", "full scan ignored the force setting or sixteen workers");
        Check(fullWarm["ARGCOUNT"] == "3" && fullWarm["ARG2"] == "16", "full scan options leaked into the pipeline arguments");
        var play = Engine.BuildStart(probe,p,deepRoot,true);
        foreach (string key in new [] { "VICTORY_HOME", "VICTORY_GAME_DIR", "VICTORY_CACHE_DIR", "VICTORY_NATIVE_1440P", "VICTORY_WINDOWS_BAR_MB", "VICTORY_MENU_DLSS", "VICTORY_FIRSTLANE_PAIR" })
            Check(scanned[key] == play.EnvironmentVariables[key] && warmed[key] == play.EnvironmentVariables[key], "deep preparation diverged from gameplay setting " + key);
        Check(play.Arguments.StartsWith("run ") && !play.RedirectStandardOutput && !play.RedirectStandardError, "deep preparation changed the subsequent gameplay start");
        foreach (bool missing in new [] { true, false })
        {
            string invalid = Path.Combine(deepRoot,missing ? "missing-game-folder" : "invalid-game-folder");
            var invalidScan = DeepProbe(probe,p,deepRoot,invalid + ".trace");
            var invalidWarm = DeepProbe(probe,p,deepRoot,invalid + ".trace");
            if (missing) invalidScan.EnvironmentVariables.Remove("VICTORY_GAME_DIR");
            else invalidScan.EnvironmentVariables["VICTORY_GAME_DIR"] = Path.Combine(deepRoot,"does-not-exist");
            Reject(() => ShaderPreparation.RunDeepAsync(invalidScan,invalidWarm,invalid,null,CancellationToken.None).GetAwaiter().GetResult(), "deep preparation accepted a missing game folder");
            Check(!File.Exists(invalid + ".trace"), "invalid folder started a scan using an implicit engine default");
        }
        foreach (bool failScan in new [] { true, false })
        {
            string failure = Path.Combine(deepRoot,failScan ? "scan-failure" : "pipeline-failure");
            var failedScan = DeepProbe(probe,p,deepRoot,failure + ".trace");
            var failedWarm = DeepProbe(probe,p,deepRoot,failure + ".trace");
            if (failScan) failedScan.EnvironmentVariables["VICTORY_TEST_SCAN"] = "fail";
            else failedWarm.EnvironmentVariables["VICTORY_TEST_WARM"] = "fail";
            Check(ShaderPreparation.RunDeepAsync(failedScan,failedWarm,failure,null,CancellationToken.None).GetAwaiter().GetResult() == (failScan ? 9 : 7), "deep preparation hid the failed stage exit code");
            Check(File.ReadAllLines(failure + ".trace").SequenceEqual(failScan ? new [] { "shaders:start" } : new [] { "shaders:start", "shaders:end", "warm:start" }), "deep preparation continued after a failed stage");
            if (failScan) Check(!File.Exists(failure + ".pipelines.log"), "pipeline stage started after scan failure");
        }
        foreach (bool cancelScan in new [] { true, false })
            using (var cancel = new CancellationTokenSource())
            {
                string cancelled = Path.Combine(deepRoot,cancelScan ? "scan-cancelled" : "pipeline-cancelled");
                string pidFile = cancelled + ".pids";
                var cancelledScan = DeepProbe(probe,p,deepRoot,cancelled + ".trace");
                var cancelledWarm = DeepProbe(probe,p,deepRoot,cancelled + ".trace");
                var active = cancelScan ? cancelledScan : cancelledWarm;
                active.EnvironmentVariables[cancelScan ? "VICTORY_TEST_SCAN" : "VICTORY_TEST_WARM"] = "cancel";
                active.EnvironmentVariables["VICTORY_TEST_CHILD_PID"] = pidFile;
                string preserved = Path.Combine(active.EnvironmentVariables["VICTORY_CACHE_DIR"],"existing-cache.fixture");
                File.WriteAllText(preserved,"keep existing cache");
                var task = ShaderPreparation.RunDeepAsync(cancelledScan,cancelledWarm,cancelled,null,cancel.Token,4);
                CheckCancelledChildren(task,cancel,pidFile);
                Check(File.ReadAllLines(cancelled + ".trace").SequenceEqual(cancelScan ? new [] { "shaders:start" } : new [] { "shaders:start", "shaders:end", "warm:start" }), "deep preparation started another stage after cancellation");
                Check(File.ReadAllText(preserved) == "keep existing cache", "cancelling deep preparation removed existing cache content");
                if (cancelScan) Check(!File.Exists(cancelled + ".pipelines.log"), "pipeline stage started after scan cancellation");
            }
        foreach (bool deep in new [] { false, true })
            using (var cancel = new CancellationTokenSource())
            {
                string cancelled = Path.Combine(deepRoot,deep ? "deep-pre-cancelled" : "warm-pre-cancelled");
                var cancelledScan = DeepProbe(probe,p,deepRoot,cancelled + ".trace");
                var cancelledWarm = DeepProbe(probe,p,deepRoot,cancelled + ".trace");
                cancel.Cancel(); bool observed = false;
                try
                {
                    var task = deep ? ShaderPreparation.RunDeepAsync(cancelledScan,cancelledWarm,cancelled,null,cancel.Token,4)
                        : ShaderPreparation.RunAsync(cancelledWarm,cancelled,null,cancel.Token,true,4);
                    task.GetAwaiter().GetResult();
                }
                catch (OperationCanceledException) { observed = true; }
                Check(observed && !File.Exists(cancelled + ".trace"), "pre-cancelled preparation started a process");
            }
    }
    private static string MenuRequest(Preferences p)
    {
        return "COASTLINE_MENU_V1\nRevision=" + p.Revision + "\nProfile=" + p.Resolution
            + "\nResolution=1440p\nAutomaticDlss=0\nLowMemory=0\nFpsLimit=137\nMouseKeyboard=1\nShowFps=0\nShowStats=1\n";
    }
    private static void CheckMenuSettings(string probe, Preferences source, string root)
    {
        string settingsRoot = Path.Combine(root,"menu-settings"); Directory.CreateDirectory(settingsRoot);
        foreach (bool legacy in new [] { false, true })
        {
            string firstRoot = Path.Combine(settingsRoot,legacy ? "legacy" : "first-install"); Directory.CreateDirectory(firstRoot);
            if (legacy) File.WriteAllText(Path.Combine(firstRoot,"settings.xml"),"<Coastline><FpsLimit>61</FpsLimit></Coastline>");
            string warning;
            var shown = MenuSettings.LoadForLauncher(firstRoot,out warning);
            var saving = MenuSettings.LoadForLauncher(firstRoot,out warning);
            Check(shown.Revision == saving.Revision && shown.Revision == "", "unsaved/legacy settings identity changed between opening Settings and saving");
            shown.Save(firstRoot);
            Check(MenuSettings.ValidToken(shown.Revision) && Preferences.Load(firstRoot).Revision == shown.Revision, "first settings save did not establish a persistent revision");
        }
        var p = source.Copy(); p.Resolution="1080p"; p.PrepareAllShaders=true; p.ShaderWorkers=4; p.Save(settingsRoot);
        string before = File.ReadAllText(Path.Combine(settingsRoot,"settings.xml"));
        string request = MenuRequest(p);
        File.WriteAllText(MenuSettings.FilePath(settingsRoot),request);
        var preview = MenuSettings.ReadPending(settingsRoot,p);
        Check(File.ReadAllText(Path.Combine(settingsRoot,"settings.xml")) == before && preview.Revision == p.Revision, "validating a handoff committed settings before the old game exited");
        var applied = MenuSettings.ApplyPending(settingsRoot);
        Check(applied.Resolution == "1440p" && applied.FpsLimit == 137 && !applied.AutomaticDlss && !applied.LowMemory && applied.MouseKeyboard == true, "supported F1 choices were not persisted together");
        Check(!applied.ShowFps && applied.ShowStats && applied.Game == p.Game && applied.Streamline == p.Streamline && applied.PrepareAllShaders && applied.ShaderWorkers == 4, "F1 preferences lost live overlays, paths or full preparation choices");
        Check(applied.Revision != p.Revision && !File.Exists(MenuSettings.FilePath(settingsRoot)), "successful handoff was replayable");
        var actual = ReadProbe(Engine.BuildStart(probe,Preferences.Load(settingsRoot),settingsRoot,true));
        Check(actual["VICTORY_COASTLINE_RESOLUTION"] == "1440p" && actual["VICTORY_COASTLINE_PROFILE"] == "1440p" && actual["VICTORY_MENU_FPS"] == "137", "relaunch ignored the F1 profile/FPS");
        Check(actual["VICTORY_COASTLINE_DLSS"] == "0" && actual["VICTORY_MENU_DLSS"] == "off" && actual["VICTORY_FPS_LINE"] == "0" && actual["VICTORY_PANEL"] == "1", "requested or live settings reverted on relaunch");
        Check(!actual.ContainsKey("VICTORY_WINDOW_KB") && actual["VICTORY_MNK"] == "1" && actual["VICTORY_FRAMEGEN"] == "0", "supported choices changed the protected renderer preset");
        string baseline = File.ReadAllText(Path.Combine(settingsRoot,"settings.xml"));
        string valid = MenuRequest(applied);
        foreach (string bad in new [] {
            request, valid.Replace("COASTLINE_MENU_V1","COASTLINE_MENU_V2"), valid.Replace("Profile=1440p","Profile=1080p"),
            valid.Replace("Resolution=1440p","Resolution=4k"), valid.Replace("FpsLimit=137","FpsLimit=1000"),
            valid.Replace("FpsLimit=137","FpsLimit= 137"), valid.Replace("AutomaticDlss=0","AutomaticDlss=quality"),
            valid.Replace("LowMemory=0","MouseKeyboard=0"), valid + "VICTORY_MENU_PLAY=powershell.exe\n",
            valid.Replace("MouseKeyboard=1","VICTORY_MNK_BINDINGS=untrusted.ini"), new string('x',4097) })
        {
            File.WriteAllText(MenuSettings.FilePath(settingsRoot),bad);
            Reject(()=>MenuSettings.ApplyPending(settingsRoot),"invalid, stale or foreign F1 settings accepted");
            Check(File.ReadAllText(Path.Combine(settingsRoot,"settings.xml")) == baseline, "rejected handoff modified current settings");
        }
        File.WriteAllText(MenuSettings.FilePath(settingsRoot),request);
        string rejectedWarning;
        var kept = MenuSettings.LoadForLauncher(settingsRoot,out rejectedWarning);
        Check(rejectedWarning != null && kept.Revision == applied.Revision && !File.Exists(MenuSettings.FilePath(settingsRoot)), "stale F1 request blocked valid launcher settings");
        Check(Directory.GetFiles(settingsRoot,"menu-settings-v1.txt.rejected-*").Length == 1, "rejected F1 request was not preserved for inspection");
        string migration = Path.Combine(settingsRoot,"input-migration");
        Directory.CreateDirectory(Path.Combine(migration,"profiles","1080p"));
        Directory.CreateDirectory(Path.Combine(migration,"profiles","1440p"));
        File.WriteAllText(Path.Combine(migration,"profiles","1080p","settings.txt"),"VICTORY_MNK=1\nVICTORY_FRAMEGEN=6\n");
        File.WriteAllText(Path.Combine(migration,"profiles","1440p","settings.txt"),"VICTORY_MNK=0\n");
        var legacyInput = source.Copy(); legacyInput.Resolution="1080p"; legacyInput.MouseKeyboard=null;
        Check(Engine.MouseKeyboardEnabled(legacyInput,migration), "active legacy profile input opt-in was not migrated");
        legacyInput.Save(migration); legacyInput=Preferences.Load(migration); legacyInput.Resolution="1440p";
        Check(Engine.MouseKeyboardEnabled(legacyInput,migration), "profile switch silently reverted the unified input preference");
    }
    private static RestartRequest RestartFor(Process process, Preferences p, string root, bool all)
    {
        return RestartRequest.Parse(new [] { "--profile-dir", root, "--restart-engine", process.Id.ToString(),
            process.StartTime.ToUniversalTime().ToFileTimeUtc().ToString(), p.Revision, Guid.NewGuid().ToString("N"), all ? "all" : "play" });
    }
    private static void CheckRestartHandoff(string probe, Preferences source, string root)
    {
        string restartRoot = Path.Combine(root,"restart & apostrophe's Ω"); Directory.CreateDirectory(restartRoot);
        var p=source.Copy(); p.Resolution="1080p"; p.PrepareAllShaders=true; p.Save(restartRoot);
        File.WriteAllText(MenuSettings.FilePath(restartRoot),MenuRequest(p));
        using (var previous = Process.Start(new ProcessStartInfo(probe,"--wait") {UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true}))
        {
            Task waiting = null;
            try
            {
                Check(previous.StandardOutput.ReadLine() == "READY", "restart fixture did not start");
                var request=RestartFor(previous,p,restartRoot,true);
                Check(request.Root == restartRoot && request.PrepareAll, "restart lost its explicit full-preparation request or profile path");
                using (var ready = new EventWaitHandle(false,EventResetMode.ManualReset,request.EventName))
                {
                    var wrong=RestartFor(previous,p,restartRoot,false); wrong.Token=request.Token; wrong.Started++;
                    Reject(()=>RestartHandoff.WaitForPreviousExit(wrong,probe,CancellationToken.None),"restart accepted reused PID/wrong creation time");
                    Check(!ready.WaitOne(0), "invalid process was acknowledged");
                    Reject(()=>RestartHandoff.WaitForPreviousExit(request,Path.Combine(restartRoot,"other","EngineProbe.exe"),CancellationToken.None),"restart accepted another package's process");
                    Check(!ready.WaitOne(0), "wrong package was acknowledged");
                    wrong=RestartFor(previous,p,restartRoot,false); wrong.Token=request.Token; wrong.Revision=Guid.NewGuid().ToString("N");
                    Reject(()=>RestartHandoff.WaitForPreviousExit(wrong,probe,CancellationToken.None),"restart accepted stale preferences");
                    using (var cancel = new CancellationTokenSource())
                    {
                        cancel.Cancel();
                        Reject(()=>RestartHandoff.WaitForPreviousExit(request,probe,cancel.Token),"pre-cancelled restart waited or acknowledged");
                    }
                    Check(!ready.WaitOne(0) && !previous.HasExited, "rejected handoff changed the live game");
                    string before=File.ReadAllText(Path.Combine(restartRoot,"settings.xml"));
                    waiting=Task.Run(()=>RestartHandoff.WaitForPreviousExit(request,probe,CancellationToken.None));
                    Check(ready.WaitOne(5000), "valid restart did not acknowledge the held engine process");
                    Check(!waiting.Wait(150) && !previous.HasExited && !request.PreviousExited, "restart continued while the old game was still running");
                    Check(File.ReadAllText(Path.Combine(restartRoot,"settings.xml")) == before, "restart changed preferences before old-game exit");
                    previous.Kill(); previous.WaitForExit(); waiting.GetAwaiter().GetResult();
                    Check(request.PreviousExited, "restart lost its post-exit error visibility state");
                    var changed=MenuSettings.ApplyPending(restartRoot);
                    Check(changed.FpsLimit == 137 && changed.Resolution == "1440p", "restart did not commit supported settings after exit");
                    Reject(()=>RestartHandoff.WaitForPreviousExit(request,probe,CancellationToken.None),"completed restart request was replayed");
                }
            }
            finally
            {
                if (!previous.HasExited) { previous.Kill(); previous.WaitForExit(); }
                if (waiting != null) try { waiting.Wait(5000); } catch (AggregateException) { }
            }
        }
        p=Preferences.Load(restartRoot);
        foreach (bool changeDuringWait in new [] { false, true })
        using (var previous=Process.Start(new ProcessStartInfo(probe,"--wait") {UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true}))
        using (var cancel=new CancellationTokenSource())
        {
            Task waiting=null;
            try
            {
                Check(previous.StandardOutput.ReadLine()=="READY","cancel/revision fixture did not start");
                File.WriteAllText(MenuSettings.FilePath(restartRoot),MenuRequest(p));
                var request=RestartFor(previous,p,restartRoot,false);
                using (var ready=new EventWaitHandle(false,EventResetMode.ManualReset,request.EventName))
                {
                    waiting=Task.Run(()=>RestartHandoff.WaitForPreviousExit(request,probe,cancel.Token));
                    Check(ready.WaitOne(5000),"cancel/revision handoff did not acknowledge");
                    if (changeDuringWait) { p.Save(restartRoot); previous.Kill(); previous.WaitForExit(); }
                    else cancel.Cancel();
                    Reject(()=>waiting.GetAwaiter().GetResult(),"cancelled or superseded restart continued");
                    Check(changeDuringWait ? request.PreviousExited : !previous.HasExited, "restart cancellation killed the live game or lost post-exit failure state");
                    Check(Preferences.Load(restartRoot).Revision==p.Revision,"cancelled/superseded restart committed an old request");
                }
            }
            finally
            {
                cancel.Cancel();
                if (!previous.HasExited) { previous.Kill(); previous.WaitForExit(); }
                if (waiting!=null) try { waiting.Wait(5000); } catch (AggregateException) { }
            }
        }
        string[] validArgs={"--profile-dir",restartRoot,"--restart-engine","123","123456",p.Revision,Guid.NewGuid().ToString("N"),"all"};
        foreach (int at in new [] { 0,1,2,3,4,5,6,7 })
        {
            var bad=(string[])validArgs.Clone(); bad[at]=at==1 ? "relative-folder" : "powershell -Command unexpected";
            Reject(()=>RestartRequest.Parse(bad),"restart accepted malformed structured argument " + at);
        }
        Reject(()=>RestartRequest.Parse(validArgs.Concat(new [] { "--command", "unexpected" }).ToArray()),"restart accepted extra command arguments");
        foreach (string relative in new [] { "C:folder", "\\folder" })
        {
            var bad=(string[])validArgs.Clone(); bad[1]=relative;
            Reject(()=>RestartRequest.Parse(bad),"restart accepted a drive/root-relative profile directory");
        }
        File.Delete(MenuSettings.FilePath(restartRoot));
        foreach (bool forceAll in new [] { false,true })
        {
            // Force-all must override even an explicitly saved used-only preference.
            p.PrepareAllShaders=!forceAll;
            var start=Engine.BuildStart(probe,p,restartRoot,true);
            string pipelines=Path.Combine(start.EnvironmentVariables["VICTORY_CACHE_DIR"],"pipelines"); Directory.CreateDirectory(pipelines);
            File.WriteAllText(Path.Combine(pipelines,"known-pipelines.bin"),"full catalogue; no used list");
            string log=Path.Combine(restartRoot,forceAll ? "forced-all.log" : "saved-all.log");
            Engine.PrepareForPlayAsync(start,p,forceAll,log,null,CancellationToken.None).GetAwaiter().GetResult();
            var made=DecodeProbe(File.ReadAllText(log));
            Check(made["ARGCOUNT"]==(forceAll ? "3" : "4") && made["ARG0"]=="warm" &&
                (forceAll ? !made.ContainsKey("ARG3") : made["ARG3"]=="--launch-preparation"),
                "Play/restart did not pass the expected full-catalogue preparation policy");
        }
        var failed=Engine.BuildStart(probe,p,restartRoot,true); failed.EnvironmentVariables["VICTORY_TEST_WARM"]="fail";
        Reject(()=>Engine.PrepareForPlayAsync(failed,p,true,Path.Combine(restartRoot,"failed.log"),null,CancellationToken.None).GetAwaiter().GetResult(),"restart preparation failure was ignored");
        using (var cancel=new CancellationTokenSource())
        {
            var cancelled=Engine.BuildStart(probe,p,restartRoot,true);
            cancelled.EnvironmentVariables["VICTORY_TEST_WARM"]="cancel";
            string ids=Path.Combine(restartRoot,"cancel.pids"); cancelled.EnvironmentVariables["VICTORY_TEST_CHILD_PID"]=ids;
            var waiting=Engine.PrepareForPlayAsync(cancelled,p,true,Path.Combine(restartRoot,"cancel.log"),null,cancel.Token);
            var adapted=waiting.ContinueWith(t=>{t.GetAwaiter().GetResult(); return 0;},TaskScheduler.Default);
            CheckCancelledChildren(adapted,cancel,ids);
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
            Check(p.PrepareAllShaders && p.ShaderWorkers == 2, "new installs must prepare all discovered shaders with two workers");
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
            string shaderMigration = Path.Combine(root, "shader-migration"); Directory.CreateDirectory(shaderMigration);
            foreach (string setting in new [] { "", "<ShaderWorkers>0</ShaderWorkers>", "<ShaderWorkers>-1</ShaderWorkers>", "<ShaderWorkers>3</ShaderWorkers>", "<ShaderWorkers>10</ShaderWorkers>", "<ShaderWorkers>bad</ShaderWorkers>", "<ShaderWorkers>999999999999</ShaderWorkers>", "<PrepareAllShaders>bad</PrepareAllShaders>" })
            {
                File.WriteAllText(Path.Combine(shaderMigration,"settings.xml"), "<Coastline>"+setting+"</Coastline>");
                var migrated = Preferences.Load(shaderMigration);
                Check(migrated.PrepareAllShaders && migrated.ShaderWorkers == 2, "legacy or invalid shader settings must use full preparation and safe workers");
            }
            p.PrepareAllShaders = false;
            foreach (int workers in new [] { 1, 2, 4, 6, 8, 12, 16 })
            {
                p.ShaderWorkers = workers; p.Save(root);
                var selected = Preferences.Load(root);
                Check(!selected.PrepareAllShaders && selected.ShaderWorkers == workers, "shader preparation settings round trip");
                var copied = selected.Copy(); copied.PrepareAllShaders = true; copied.ShaderWorkers = 1;
                Check(!selected.PrepareAllShaders && selected.ShaderWorkers == workers, "draft shader settings changed saved preferences");
            }
            p.ShaderWorkers = 3; p.Save(root);
            Check(Preferences.Load(root).ShaderWorkers == 2, "invalid in-memory worker count was saved without normalization");
            p.PrepareAllShaders = true; p.ShaderWorkers = 2; p.Save(root);
            Check(Preferences.Load(root).PrepareAllShaders, "full preparation preference was not persisted");
            p.FpsLimit = 60;
            var warm = Engine.BuildStart(probe,p,root,true);
            Check(ShaderPreparation.DescribeProgress("83581 pipelines known, 0 made before (hash, GPU), 0 bad; 2785 to make, 2 processes") == "Preparing 2785 recorded pipelines with 2 workers…", "preparation status exposes diagnostics");
            Check(ShaderPreparation.DescribeProgress("1000 of 2785, 32 s") == "Processed 1000 of 2785 recorded pipelines · 32 seconds", "preparation progress must not count every processed pipeline as successfully prepared");
            Check(ShaderPreparation.DescribeProgress("shader scan: files=12 ready=9 translated=4 cached=5 failed=2 unreadable=1 oversized=3") == "Scanning game files · 12 files · 9 shaders ready (4 new, 5 reused) · 2 failed · 1 unreadable, 3 oversized files", "scan progress hid failures or confused new translations with cached work");
            Check(ShaderPreparation.DescribeProgress("shader scan: files=12 ready=9 translated=4 cached=5 failed=2 unreadable=1 oversized=3 corrupt=2") == "Scanning game files · 12 files · 9 shaders ready (4 new, 5 reused) · 2 failed · 1 unreadable, 3 oversized files · 2 corrupt records", "scan progress hid corrupt shader records");
            Check(ShaderPreparation.DescribeProgress("shader scan: files=12 ready=9 translated=4 cached=5 failed=2 unreadable=1 oversized=3 corrupt=0 indexed=8 bytes_read=4096").EndsWith(" · 8 files reused from index"), "scan progress hid index reuse");
            Check(ShaderPreparation.DescribeProgress("shader scan: files=12 ready=9 translated=4 cached=5 failed=2 unreadable=1 oversized=0 corrupt=0 indexed=8 bytes_read=4294967296 large_records=2").EndsWith(" · 2 oversized records · 4.0 GiB read"), "scan progress hid large archive progress");
            Check(ShaderPreparation.DescribeProgress("7 prepared, 2 refused, 1 crashed; 10 of 12 processed in 4 s") == "Pipeline pass · 7 prepared · 2 refused · 1 compiler crashes · 10 of 12 processed", "preparation summary hid refused, crashed or unprocessed pipelines");
            Check(ShaderPreparation.DescribeProgress("host pipeline library ready: 10 confirmed, 2 driver-only") == "Critical pipelines ready · 10 confirmed in the library · 2 driver-only", "mixed critical preparation lost its driver-only result");
            Check(ShaderPreparation.DescribeProgress("host pipeline library: 12/12 prepared, 0 stored, 10 loaded, 0 bytes written in 0.18 s") == null, "the diagnostic tally must not report unconfirmed success");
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
            foreach (bool all in new [] { false, true })
                foreach (int workers in new [] { 1, 2, 4, 6, 8, 12, 16, 3 })
                {
                    string log = Path.Combine(root, "warm-workers-" + all + "-" + workers + ".log");
                    Check(ShaderPreparation.RunAsync(Engine.BuildStart(probe,p,root,true),log,null,CancellationToken.None,all,workers).GetAwaiter().GetResult() == 0, "selected-worker preparation failed");
                    var actual = DecodeProbe(File.ReadAllText(log));
                    Check(actual["ARG0"] == "warm" && actual["ARG1"] == "--jobs" && actual["ARG2"] == (workers == 3 ? "2" : workers.ToString()), "worker setting did not reach the compiler command safely");
                    Check(actual["ARGCOUNT"] == (all ? "3" : "4") && (all || actual["ARG3"] == "--used"), "worker setting changed preparation coverage");
                    Check(actual["VICTORY_CACHE_DIR"] == allWarm.EnvironmentVariables["VICTORY_CACHE_DIR"] && actual["VICTORY_NATIVE_1440P"] == "1", "worker setting changed the profile or cache");
                }
            var playAfterWarm=Engine.BuildStart(probe,p,root,true);
            Check(playAfterWarm.Arguments.StartsWith("run ") && !playAfterWarm.RedirectStandardOutput,"warm leaked arguments/redirection into play");
            Check(playAfterWarm.EnvironmentVariables["VICTORY_FRAME_LOG"].EndsWith("-frames.csv"),"gameplay frame log missing");
            Check(ShaderPreparation.RunAsync(failedWarm,Path.Combine(root,"warm-failed.log"),null,CancellationToken.None).GetAwaiter().GetResult()==7,"preparation exit code was hidden");
            using(var cancel=new CancellationTokenSource())
            {
                string pidFile=Path.Combine(root,"warm-child.pid"); if(File.Exists(pidFile))File.Delete(pidFile);
                var cancelledWarm=Engine.BuildStart(probe,p,root,true);
                cancelledWarm.EnvironmentVariables["VICTORY_TEST_WARM"]="cancel"; cancelledWarm.EnvironmentVariables["VICTORY_TEST_CHILD_PID"]=pidFile;
                var task=ShaderPreparation.RunAsync(cancelledWarm,Path.Combine(root,"warm-cancelled.log"),null,cancel.Token,true,4);
                CheckCancelledChildren(task,cancel,pidFile);
            }
            CheckPreparationDiagnostics(probe,p,root);
            CheckCriticalLibraryPreparation(probe,p,root);
            CheckDeepPreparation(probe,p,root,gameDir);
            CheckMenuSettings(probe,p,root);
            CheckRestartHandoff(probe,p,root);
            string malicious = Path.Combine(root, "bad-xml"); Directory.CreateDirectory(malicious);
            File.WriteAllText(Path.Combine(malicious, "settings.xml"), "<!DOCTYPE x [<!ENTITY e SYSTEM 'file:///not-read'>]><Coastline><Game>&e;</Game></Coastline>");
            Reject(() => Preferences.Load(malicious), "DTD was accepted");
            string old = Environment.GetEnvironmentVariable("VICTORY_KEYS");
            string oldInterval = Environment.GetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS");
            string oldCache = Environment.GetEnvironmentVariable("VICTORY_SHADER_CACHE_DIR");
            string oldPlay = Environment.GetEnvironmentVariable("VICTORY_MENU_PLAY");
            string oldRevision = Environment.GetEnvironmentVariable("VICTORY_COASTLINE_REVISION");
            try
            {
                Environment.SetEnvironmentVariable("VICTORY_KEYS", "injected-key-sequence");
                Environment.SetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS", "1");
                Environment.SetEnvironmentVariable("VICTORY_SHADER_CACHE_DIR", "inherited-untrusted-cache");
                Environment.SetEnvironmentVariable("VICTORY_MENU_PLAY", "inherited-command");
                Environment.SetEnvironmentVariable("VICTORY_COASTLINE_REVISION", "old-revision");
                foreach (int cap in new [] { 30, 60, 61, 137, 144, 240, 1000 })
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
                Check(values["VICTORY_COASTLINE_MENU"] == "1" && values["VICTORY_COASTLINE_REVISION"] == p.Revision && !values.ContainsKey("VICTORY_MENU_PLAY"), "ambient menu commands or revisions leaked into the supported handoff");
                Check(values["VICTORY_COASTLINE_DLSS"] == "1" && values["VICTORY_MENU_DLSS"] == "off", "automatic DLSS request was confused with effective availability");
                Check(values["VICTORY_MENU_DLSS"] == "off" && !values.ContainsKey("VICTORY_DLSS"), "no-DLSS fallback");
                Check(values["VICTORY_FRAMEGEN"] == "0" && values["VICTORY_FIRSTLANE_PAIR"] == "0", "untested features enabled");
                Check(values["VICTORY_WINDOWS_BAR_MB"] == "4096", "low-memory profile differs");
                string xCache = values["VICTORY_CACHE_DIR"];
                string shaderCache = values["VICTORY_SHADER_CACHE_DIR"];
                Check(shaderCache == Path.Combine(root,"cache","shaders") && !shaderCache.StartsWith(xCache + Path.DirectorySeparatorChar), "shared translation cache was inherited or placed under a profile cache");
                p.Resolution = "1080p"; p.LowMemory = false;
                values = ReadProbe(Engine.BuildStart(probe,p,root,true));
                Check(values["ARG3"] == "series-s" && !values.ContainsKey("VICTORY_NATIVE_1440P"), "1080p profile");
                Check(values["VICTORY_CACHE_DIR"] != xCache && values["VICTORY_DATA_DIR"] == Path.Combine(root,"data"), "resolution must isolate caches and retain saves");
                Check(values["VICTORY_SHADER_CACHE_DIR"] == shaderCache && Path.Combine(values["VICTORY_CACHE_DIR"],"pipelines") != Path.Combine(xCache,"pipelines"), "translation sharing merged profile pipeline or sampler roots");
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
                string menuFile = Path.Combine(root,"profiles","1080p","settings.txt");
                string bindingsFile = Path.Combine(root,"bindings.ini");
                p.MouseKeyboard = null;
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
                string testFile = GameTests.CreateOrOpenPath(root);
                Check(!Engine.BuildStart(probe,p,root,true).EnvironmentVariables.ContainsKey("VICTORY_PIPELINE_DEMAND_PERMIT"), "the sample enables experiments by default");
                File.WriteAllText(testFile, "PrioritizeDemandPermits=1\nPrioritizeRepeatedTimeouts=1\nWarmLimit=16\nMemoryCheckpoints=1\nScreenshots=1\nEarlyDepth=0\nPopWatch=60-66\n");
                var testStart = Engine.BuildStart(probe,p,root,true);
                Check(GameTests.WarmLimitArgument(testStart) == " --limit 16", "test warm budget not forwarded");
                values = ReadProbe(testStart);
                Check(values["VICTORY_PIPELINE_DEMAND_PERMIT"] == "1" && values["VICTORY_DEPTH_PLANE_EARLY"] == "0", "test switches not forwarded");
                Check(values["VICTORY_PIPELINE_URGENT"] == "1", "urgent pipeline queue switch not forwarded");
                Check(values["VICTORY_MEMORY_CHECKPOINT_FILE"] == Path.Combine(root,"logs","memory-checkpoint.txt"), "memory checkpoint escaped the run folder");
                Check(Directory.Exists(values["VICTORY_CAPTURE"]) && values["VICTORY_CAPTURE_ON_DEMAND"] == "1", "manual screenshot folder not created");
                Check(Directory.Exists(values["VICTORY_POP_FOLDER"]) && values["VICTORY_POP_WATCH"] == "60-66", "pop watch not forwarded");
                File.WriteAllText(testFile,"Tune=1\n");
                Reject(()=>Engine.BuildStart(probe,p,root,false),"arbitrary test switch accepted");
                File.WriteAllText(testFile,"PopWatch=60-120\n");
                Reject(()=>Engine.BuildStart(probe,p,root,false),"unbounded pop capture accepted");
                File.WriteAllText(testFile,"WarmLimit=16\nWarmLimit=3\n");
                Reject(()=>Engine.BuildStart(probe,p,root,false),"duplicate test setting accepted");
                File.Delete(testFile);
            }
            finally
            {
                Environment.SetEnvironmentVariable("VICTORY_KEYS",old); Environment.SetEnvironmentVariable("VICTORY_FRAME_INTERVAL_MS",oldInterval);
                Environment.SetEnvironmentVariable("VICTORY_SHADER_CACHE_DIR",oldCache); Environment.SetEnvironmentVariable("VICTORY_MENU_PLAY",oldPlay);
                Environment.SetEnvironmentVariable("VICTORY_COASTLINE_REVISION",oldRevision);
            }
            string[] complex = { "", "a b", "one\"two", "trailing\\", "slash\\\"quote", "& | % ; $`", "非ASCII Ω" };
            var quoteInfo = new ProcessStartInfo(probe) { UseShellExecute=false,CreateNoWindow=true,Arguments=String.Join(" ",complex.Select(Engine.Quote)) };
            var quoted = ReadProbe(quoteInfo);
            for (int i=0;i<complex.Length;i++) Check(quoted["ARG"+i] == complex[i], "quote round trip " + i);
            Reject(()=>Engine.ValidateGame(Path.Combine(root,"missing.exe")),"missing title accepted");
            Reject(()=>Engine.ValidateGame(probe),"wrong title accepted");
            File.WriteAllText(game,"not a PE"); Reject(()=>Engine.ValidateGame(game),"invalid title accepted");
            File.Copy(probe,game,true);
            Reject(()=>Engine.BuildStart(Path.Combine(root,"missing-engine.exe"),p,root,false),"missing engine accepted");
            Console.WriteLine("Coastline settings and restart regression scenarios passed");
            Console.WriteLine("PASS: " + assertions + " assertions; real child-process argument/environment checks, profile isolation, preference persistence, XML protection and validation.");
            return 0;
        }
        catch(Exception ex) { Console.Error.WriteLine(ex); return 1; }
    }
}
