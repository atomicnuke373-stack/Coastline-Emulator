using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;

namespace Coastline
{
    public static class GameTests
    {
        private static readonly Dictionary<string, string> Switches = new Dictionary<string, string>(StringComparer.Ordinal)
        {
            { "ReserveRequestedWorker", "VICTORY_PIPELINE_REQUEST_WORKER" },
            { "PrioritizeDemandPermits", "VICTORY_PIPELINE_DEMAND_PERMIT" },
            { "PrioritizeRepeatedTimeouts", "VICTORY_PIPELINE_URGENT" },
            { "HostLibraryPreflight", "VICTORY_HOST_LIBRARY_PREFLIGHT" },
            { "TracePipelineStages", "VICTORY_PIPELINE_STAGE_TRACE" },
            { "WarmByCompileCost", "VICTORY_WARM_STALL_COST" },
            { "PersistentWarmWorkers", "VICTORY_WARM_PERSISTENT" },
            { "TrimUploadPool", "VICTORY_SEND_POOL_PRESSURE_TRIM" },
            { "TrimIdleExactViews", "VICTORY_EXACT_IDLE_TRIM" },
            { "ReusePreludePool", "VICTORY_PRELUDE_POOL" },
            { "EarlyDepth", "VICTORY_DEPTH_PLANE_EARLY" },
            { "DeferTexturePublication", "VICTORY_SHOW_NEW_LATER" },
            { "KeepPreviousTexture", "VICTORY_KEEP_SHOWN" },
            { "TraceFixedTextureSlots", "VICTORY_TRACE_FIXED_SRVS" },
            { "TracePortals", "VICTORY_WALLS_TRACE" },
        };

        private const string FileName = "game-tests.ini";
        private const string WarmLimitVariable = "COASTLINE_TEST_WARM_LIMIT";

        public static string CreateOrOpenPath(string root)
        {
            string file = Path.Combine(root, FileName);
            if (File.Exists(file)) return file;
            Directory.CreateDirectory(root);
            File.WriteAllText(file, @"# Change one line per comparison, then launch from the same save.
# Uncomment a setting to apply it. 1 enables it. 0 disables it.
# ReserveRequestedWorker=1
# PrioritizeDemandPermits=1
# PrioritizeRepeatedTimeouts=1
# HostLibraryPreflight=0
# TracePipelineStages=1
# PipelineWorkers=2
# WarmByCompileCost=1
# WarmLimit=16
# PersistentWarmWorkers=1
# TrimUploadPool=0
# TrimIdleExactViews=1
# ReusePreludePool=0
# MemoryCheckpoints=1
# EarlyDepth=0
# DeferTexturePublication=0
# KeepPreviousTexture=0
# TraceFixedTextureSlots=1
# TracePortals=1
# Screenshots=1
# PopWatch=60-66
# Adapter=Intel
");
            return file;
        }

        public static string WarmLimitArgument(ProcessStartInfo start)
        {
            int limit;
            string value = start.EnvironmentVariables[WarmLimitVariable];
            return Int32.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out limit)
                && limit >= 1 && limit <= 4096 ? " --limit " + limit.ToString(CultureInfo.InvariantCulture) : "";
        }

        public static void Apply(ProcessStartInfo start, string root, string logs, string session, bool createDirectories)
        {
            var env = start.EnvironmentVariables;
            env.Remove(WarmLimitVariable);
            string file = Path.Combine(root, FileName);
            if (!File.Exists(file)) return;
            if (new FileInfo(file).Length > 16384) throw new InvalidDataException(FileName + " exceeds 16 KiB.");
            var applied = new HashSet<string>(StringComparer.Ordinal);
            foreach (string raw in File.ReadLines(file))
            {
                string line = raw.Trim();
                if (line.Length == 0 || line.StartsWith("#", StringComparison.Ordinal)) continue;
                int split = line.IndexOf('=');
                if (split <= 0) throw new InvalidDataException("Expected a setting and value in " + FileName + ".");
                string key = line.Substring(0, split).Trim();
                string value = line.Substring(split + 1).Trim();
                if (!applied.Add(key)) throw new InvalidDataException("Duplicate game test option " + key + ".");
                string variable;
                if (Switches.TryGetValue(key, out variable))
                {
                    RequireBoolean(key, value);
                    env[variable] = value;
                }
                else if (key == "PipelineWorkers" || key == "WarmLimit")
                {
                    int count;
                    int maximum = key == "PipelineWorkers" ? 16 : 4096;
                    if (!Int32.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out count) || count < 1 || count > maximum)
                        throw new InvalidDataException(key + " must be between 1 and " + maximum + ".");
                    env[key == "PipelineWorkers" ? "VICTORY_PIPELINE_WORKERS" : WarmLimitVariable] = count.ToString(CultureInfo.InvariantCulture);
                }
                else if (key == "Adapter")
                {
                    if (String.IsNullOrWhiteSpace(value) || value.Length > 100)
                        throw new InvalidDataException("Enter a graphics adapter name of up to 100 characters.");
                    env["VICTORY_ADAPTER"] = value;
                }
                else if (key == "MemoryCheckpoints" || key == "Screenshots")
                {
                    RequireBoolean(key, value);
                    if (value == "0") continue;
                    if (key == "MemoryCheckpoints")
                        env["VICTORY_MEMORY_CHECKPOINT_FILE"] = Path.Combine(logs, "memory-checkpoint.txt");
                    else
                    {
                        string pictures = Path.Combine(logs, session + "-screenshots");
                        if (createDirectories) Directory.CreateDirectory(pictures);
                        env["VICTORY_CAPTURE"] = pictures;
                        env["VICTORY_CAPTURE_ON_DEMAND"] = "1";
                        env["COASTLINE_CAPTURE_NATIVE"] = "1";
                    }
                }
                else if (key == "PopWatch")
                {
                    int from, to;
                    string[] range = value.Split('-');
                    if (range.Length != 2 || !Int32.TryParse(range[0], NumberStyles.None, CultureInfo.InvariantCulture, out from)
                        || !Int32.TryParse(range[1], NumberStyles.None, CultureInfo.InvariantCulture, out to)
                        || to <= from || to > 21600 || to - from > 15)
                        throw new InvalidDataException("PopWatch needs a seconds range up to 15 seconds long, for example 60-66.");
                    string pictures = Path.Combine(logs, session + "-texture-pop");
                    if (createDirectories) Directory.CreateDirectory(pictures);
                    env["VICTORY_POP_WATCH"] = value;
                    env["VICTORY_POP_FOLDER"] = pictures;
                }
                else throw new InvalidDataException("Unknown game test option " + key + ".");
            }
            if (applied.Count != 0) env["VICTORY_LOG"] = "info";
        }

        private static void RequireBoolean(string key, string value)
        {
            if (value != "0" && value != "1") throw new InvalidDataException(key + " must be 0 or 1.");
        }
    }
}
