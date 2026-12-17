using Octavia.Common.V1;
using Octavia.Driver.V1;
using System.Diagnostics;
using System.Text.Json;

namespace Octavia.DriverHost;

public interface IDriver : IDisposable
{
    Value Read(PointRef point);
}

public static class DriverFactory
{
    private static readonly Dictionary<string, Func<JsonElement, IDriver>> Registry =
        new(StringComparer.OrdinalIgnoreCase) { ["Simulator"] = _ => new SimulatorDriver() };

    public static IDriver Create(JsonElement parameters)
    {
        if (parameters.ValueKind != JsonValueKind.Object ||
            !parameters.TryGetProperty("driver", out var name) || name.ValueKind != JsonValueKind.String ||
            !Registry.TryGetValue(name.GetString()!, out var create))
            throw new ArgumentException("Unknown or missing params.driver");
        return create(parameters);
    }
}

// Pull adaptation of the prototype. Core owns the scan clock.
public sealed class SimulatorDriver : IDriver
{
    private readonly Stopwatch clock = Stopwatch.StartNew();

    public static bool Valid(PointRef p) => !string.IsNullOrWhiteSpace(p.Address) &&
        p.DataType.ToLowerInvariant() is "int" or "i64" or "bool" or "float" or "double" or "f64";

    public Value Read(PointRef point)
    {
        double now = clock.Elapsed.TotalSeconds;
        string name = point.Name.ToLowerInvariant();
        double value = Generate(now, name, point.Handle);
        return point.DataType.ToLowerInvariant() switch
        {
            "int" or "i64" => new Value { I64 = (long)Math.Round(value) },
            "bool" => new Value { Bool = value > 0.5 },
            _ => new Value { F64 = Math.Round(value, 3) }
        };
    }

    private static double Generate(double now, string name, uint handle)
    {
        if (name.Contains("温度") || name.Contains("temp"))
            return 25.0 + 10.0 * Math.Sin(now * 0.1) + Random.Shared.NextDouble() * 2.0;

        if (name.Contains("压力") || name.Contains("press"))
            return 0.5 + 0.3 * Math.Sin(now * 0.05) + Random.Shared.NextDouble() * 0.1;

        if (name.Contains("流量") || name.Contains("flow"))
            return 100.0 + 30.0 * Math.Sin(now * 0.08 + 1.0) + Random.Shared.NextDouble() * 5.0;

        if (name.Contains("转速") || name.Contains("speed"))
            return 1500.0 + 200.0 * Math.Sin(now * 0.15) + Random.Shared.NextDouble() * 20.0;

        if (name.Contains("液位") || name.Contains("level"))
            return 50.0 + 20.0 * Math.Sin(now * 0.03) + Random.Shared.NextDouble() * 2.0;

        if (name.Contains("开关") || name.Contains("switch"))
            return Math.Sin(now * 0.5) > 0 ? 1.0 : 0.0;

        // 默认随机波形
        return 50.0 + 30.0 * Math.Sin(now * 0.07 + handle) + Random.Shared.NextDouble() * 5.0;
    }

    public void Dispose() => clock.Stop();
}
