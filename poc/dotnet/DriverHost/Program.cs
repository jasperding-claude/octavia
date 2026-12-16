// Octavia C# driver host (PoC).
// A sidecar process that lets the Rust engine use drivers written in C#,
// including drivers taken unchanged from the twin-data-collector prototype.
// The engine starts it with: Octavia.DriverHost --listen 127.0.0.1:50062
using System;
using System.Net;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Server.Kestrel.Core;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Octavia.DriverHost;

var listen = "127.0.0.1:50062";
for (int i = 0; i < args.Length - 1; i++)
    if (args[i] == "--listen") listen = args[i + 1];
var ep = IPEndPoint.Parse(listen);

var builder = WebApplication.CreateSlimBuilder(args);
builder.Logging.SetMinimumLevel(LogLevel.Warning);
builder.WebHost.ConfigureKestrel(k => k.Listen(ep, o => o.Protocols = HttpProtocols.Http2));
builder.Services.AddGrpc();
builder.Services.AddSingleton<PrototypeDriverAdapter>();
var app = builder.Build();
app.MapGrpcService<DriverService>();
Console.Error.WriteLine($"Octavia.DriverHost listening on {listen}");
app.Run();
