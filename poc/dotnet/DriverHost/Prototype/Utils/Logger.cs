// Shim for the prototype's WinForms-based Logger (twin-data-collector Utils/Logger.cs).
// The driver host runs headless, so log lines go to stderr.
using System;

namespace IndustrialDataCollection.Utils
{
    public static class Logger
    {
        public static void Debug(string m) { }
        public static void Info(string m) => Console.Error.WriteLine($"[info] {m}");
        public static void Warn(string m) => Console.Error.WriteLine($"[warn] {m}");
        public static void Error(string m, Exception ex = null) => Console.Error.WriteLine($"[error] {m} {ex?.Message}");
    }
}
