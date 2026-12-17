using Grpc.Core;
using Octavia.Common.V1;
using Octavia.Driver.V1;
using System.Text.Json;

namespace Octavia.DriverHost;

public sealed class DriverService : Driver.V1.Driver.DriverBase, IDisposable
{
    private readonly Dictionary<string, IDriver> sessions = new();
    private const int MaxBatch = 4096;

    private static RpcException Invalid(string message) => new(new Status(StatusCode.InvalidArgument, message));
    private static string Key(string id) => string.IsNullOrWhiteSpace(id) ? throw Invalid("Missing device_id") : id;

    public override Task<DriverInfo> Describe(Empty request, ServerCallContext context) =>
        Task.FromResult(request == null ? throw Invalid("Missing request") : new DriverInfo
        {
            Plugin = new PluginInfo
            {
                Id = "octavia.driver.dotnet", Version = "0.1.0", SdkVersion = "0.1.0",
                Language = "csharp", Kind = "driver", ParamsSchema = "{}"
            },
            MaxBatch = MaxBatch
        });

    public override Task<HealthReply> Health(Empty request, ServerCallContext context) =>
        Task.FromResult(request == null ? throw Invalid("Missing request") : new HealthReply { Healthy = true });

    public override Task<Validation> ValidateAddress(PointRef request, ServerCallContext context) =>
        Task.FromResult(SimulatorDriver.Valid(request) ? new Validation { Valid = true } :
            new Validation { Message = "Expected a nonempty address and numeric or boolean type" });

    public override Task<Empty> OpenSession(ConnectRequest request, ServerCallContext context)
    {
        var id = Key(request.DeviceId);
        try
        {
            using var json = JsonDocument.Parse(request.ParamsJson);
            var driver = DriverFactory.Create(json.RootElement);
            lock (sessions)
            {
                if (sessions.Remove(id, out var old)) old.Dispose();
                sessions.Add(id, driver);
            }
        }
        catch (JsonException) { throw Invalid("Malformed params_json"); }
        catch (ArgumentException ex) { throw Invalid(ex.Message); }
        return Task.FromResult(new Empty());
    }

    public override Task<Empty> CloseSession(DeviceRef request, ServerCallContext context)
    {
        lock (sessions)
            if (sessions.Remove(Key(request.DeviceId), out var driver)) driver.Dispose();
        return Task.FromResult(new Empty());
    }

    public override Task<SampleBatch> ReadBatch(ReadBatchRequest request, ServerCallContext context)
    {
        if (request.Points.Count is 0 or > MaxBatch) throw Invalid("Invalid batch size");
        var batch = new SampleBatch();
        lock (sessions)
        {
            if (!sessions.TryGetValue(Key(request.DeviceId), out var driver))
                throw new RpcException(new Status(StatusCode.FailedPrecondition, "No session"));
            long now = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
            foreach (var point in request.Points)
            {
                if (!SimulatorDriver.Valid(point)) throw Invalid("Invalid point");
                batch.Samples.Add(new Sample
                {
                    Point = point.Handle, SourceTs = now, ServerTs = now,
                    Quality = new Quality(), Value = driver.Read(point)
                });
            }
        }
        return Task.FromResult(batch);
    }

    public override Task<Empty> Write(WriteRequest request, ServerCallContext context) =>
        throw (request.Point == null || request.Value == null ? Invalid("Missing point or value") :
            new RpcException(new Status(StatusCode.Unimplemented, "Read-only driver")));

    public override Task Subscribe(ReadBatchRequest request, IServerStreamWriter<SampleBatch> stream, ServerCallContext context) =>
        throw (request.Points.Count == 0 ? Invalid("Missing points") :
            new RpcException(new Status(StatusCode.Unimplemented, "Polling only")));

    public void Dispose()
    {
        lock (sessions)
        {
            foreach (var driver in sessions.Values) driver.Dispose();
            sessions.Clear();
        }
    }
}
