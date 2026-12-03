using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
internal static class EngineProbe
{
    private static string Encode(string s) { return Convert.ToBase64String(Encoding.UTF8.GetBytes(s)); }
    public static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--wait") { Console.WriteLine("READY"); Console.Out.Flush(); System.Threading.Thread.Sleep(30000); return 0; }
        string phase = args.Length != 0 && (args[0] == "warm" || args[0] == "shaders") ? args[0] : null;
        if (phase == "warm" && Array.IndexOf(args, "--host-library") >= 0) phase = "host-library";
        string trace = Environment.GetEnvironmentVariable("VICTORY_TEST_TRACE");
        if (phase != null && !String.IsNullOrEmpty(trace)) File.AppendAllText(trace, phase + ":start\n");
        string mode = phase == "warm" ? Environment.GetEnvironmentVariable("VICTORY_TEST_WARM")
            : phase == "host-library" ? Environment.GetEnvironmentVariable("VICTORY_TEST_HOST_LIBRARY")
            : phase == "shaders" ? Environment.GetEnvironmentVariable("VICTORY_TEST_SCAN") : null;
        if (mode == "hold") { System.Threading.Thread.Sleep(30000); return 0; }
        if (mode == "cancel")
        {
            var children = new List<Process>();
            try
            {
                var ids = new List<string>();
                for (int i = 0; i < 2; i++)
                {
                    var child = Process.Start(new ProcessStartInfo(System.Reflection.Assembly.GetExecutingAssembly().Location,"--wait") {UseShellExecute=false,CreateNoWindow=true,RedirectStandardOutput=true});
                    children.Add(child);
                    if (child.StandardOutput.ReadLine() != "READY") return 8;
                    ids.Add(child.Id.ToString());
                }
                string pidFile = Environment.GetEnvironmentVariable("VICTORY_TEST_CHILD_PID");
                File.WriteAllLines(pidFile + ".tmp", ids);
                File.Move(pidFile + ".tmp", pidFile);
                Console.WriteLine("Preparing fixture shaders"); Console.Out.Flush();
                System.Threading.Thread.Sleep(30000); return 0;
            }
            finally
            {
                foreach (var child in children)
                {
                    if (!child.HasExited) { child.Kill(); child.WaitForExit(); }
                    child.Dispose();
                }
            }
        }
        if (mode == "fail") return phase == "shaders" ? 9 : 7;
        Console.WriteLine("ARGCOUNT=" + args.Length);
        for (int i = 0; i < args.Length; i++) Console.WriteLine("ARG" + i + "=" + Encode(args[i]));
        foreach (DictionaryEntry entry in Environment.GetEnvironmentVariables())
            if (((string)entry.Key).StartsWith("VICTORY_")) Console.WriteLine(entry.Key + "=" + Encode((string)entry.Value));
        if (phase != null && !String.IsNullOrEmpty(trace)) File.AppendAllText(trace, phase + ":end\n");
        return 0;
    }
}
