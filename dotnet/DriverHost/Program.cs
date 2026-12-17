using Microsoft.AspNetCore.Server.Kestrel.Core;
using Octavia.DriverHost;


var builder = WebApplication.CreateSlimBuilder(args);
var path = builder.Configuration["listen"] ?? throw new ArgumentException("--listen required");
var level = builder.Configuration["log-level"]?.ToLowerInvariant() switch
{
    "trace" => LogLevel.Trace,
    "debug" => LogLevel.Debug,
    "info" or null => LogLevel.Information,
    "warn" => LogLevel.Warning,
    "error" => LogLevel.Error,
    _ => throw new ArgumentException("Invalid --log-level")
};
builder.Logging.ClearProviders().SetMinimumLevel(level).AddProvider(new SidecarLogs());
if (level >= LogLevel.Information)
    builder.Logging.AddFilter("Microsoft", LogLevel.Warning > level ? LogLevel.Warning : level);
if (OperatingSystem.IsWindows())
    builder.WebHost.UseNamedPipes();
builder.Services.AddGrpc();
builder.Services.AddSingleton<DriverService>();
builder.WebHost.ConfigureKestrel(options =>
{
    static void Http2(ListenOptions listener) => listener.Protocols = HttpProtocols.Http2;
    if (OperatingSystem.IsWindows())
        options.ListenNamedPipe(Path.GetFileName(path), Http2);
    else
        options.ListenUnixSocket(Path.GetFullPath(path), Http2);
});
var app = builder.Build();
app.MapGrpcService<DriverService>();
app.Lifetime.ApplicationStarted.Register(() =>
    app.Logger.LogInformation("Listening with GC heap limit {Bytes} bytes", GC.GetGCMemoryInfo().TotalAvailableMemoryBytes));
await app.RunAsync();
