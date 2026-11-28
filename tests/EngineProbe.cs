using System;
using System.Collections;
using System.IO;
using System.Text;
internal static class EngineProbe
{
    private static string Encode(string s) { return Convert.ToBase64String(Encoding.UTF8.GetBytes(s)); }
    public static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--wait") { Console.WriteLine("READY"); Console.Out.Flush(); System.Threading.Thread.Sleep(30000); return 0; }
        Console.WriteLine("ARGCOUNT=" + args.Length);
        for (int i = 0; i < args.Length; i++) Console.WriteLine("ARG" + i + "=" + Encode(args[i]));
        foreach (DictionaryEntry entry in Environment.GetEnvironmentVariables())
            if (((string)entry.Key).StartsWith("VICTORY_")) Console.WriteLine(entry.Key + "=" + Encode((string)entry.Value));
        return 0;
    }
}
