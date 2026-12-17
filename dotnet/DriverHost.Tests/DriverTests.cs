using System.Text.Json;
using Grpc.Core;
using Octavia.Common.V1;
using Octavia.Driver.V1;
using Octavia.DriverHost;

namespace DriverHost.Tests;

public class DriverTests
{
    private static readonly PointRef Point = new() { Handle = 42, Name = "temp", Address = "t", DataType = "float" };
    private static readonly ConnectRequest Open = new() { DeviceId = "d", ParamsJson = """{"driver":"Simulator"}""" };
    private static readonly ReadBatchRequest Read = new() { DeviceId = "d", Points = { Point } };

    private static async Task Error(Func<Task> call, StatusCode code = StatusCode.InvalidArgument) =>
        Assert.Equal(code, (await Assert.ThrowsAsync<RpcException>(call)).StatusCode);

    [Fact]
    public void FactoryAndSimulator()
    {
        using var driver = DriverFactory.Create(JsonSerializer.Deserialize<JsonElement>(Open.ParamsJson));
        Assert.IsType<SimulatorDriver>(driver);
        Assert.InRange(driver.Read(Point).F64, 15, 37);
        Assert.Throws<ArgumentException>(() => DriverFactory.Create(JsonSerializer.SerializeToElement(new { driver = "unknown" })));
    }

    [Fact]
    public async Task DescribeAndHealth()
    {
        using var service = new DriverService();
        var info = await service.Describe(new(), null!);
        Assert.Equal("octavia.driver.dotnet", info.Plugin.Id);
        Assert.Equal("0.1.0", info.Plugin.SdkVersion);
        Assert.True(info.MaxBatch >= 100);
        Assert.False(info.SupportsSubscribe || info.SupportsWrite);
        Assert.True((await service.Health(new(), null!)).Healthy);
        await Error(() => service.Describe(null!, null!));
        await Error(() => service.Health(null!, null!));
    }

    [Fact]
    public async Task ValidateAndReadSession()
    {
        using var service = new DriverService();
        Assert.True((await service.ValidateAddress(Point, null!)).Valid);
        Assert.False((await service.ValidateAddress(new(), null!)).Valid);
        await Error(() => service.OpenSession(new() { DeviceId = "d", ParamsJson = "{" }, null!));
        await Error(() => service.OpenSession(new() { DeviceId = "d", ParamsJson = "{}" }, null!));
        await service.OpenSession(Open, null!);
        await Error(() => service.ReadBatch(new() { DeviceId = "d" }, null!));
        var sample = Assert.Single((await service.ReadBatch(Read, null!)).Samples);
        Assert.Equal(Point.Handle, sample.Point);
        Assert.Equal(0u, sample.Quality.Bits);
        Assert.Equal(Value.KindOneofCase.F64, sample.Value.KindCase);
        Assert.True(sample.SourceTs > 0);
        await Error(() => service.CloseSession(new(), null!));
        await service.CloseSession(new() { DeviceId = "d" }, null!);
        await Error(() => service.ReadBatch(Read, null!), StatusCode.FailedPrecondition);
    }

    [Fact]
    public async Task PollOnly()
    {
        using var service = new DriverService();
        await service.OpenSession(Open, null!);
        await Error(() => service.Write(new(), null!));
        await Error(() => service.Write(new() { DeviceId = "d", Point = Point, Value = new() { F64 = 2 } }, null!), StatusCode.Unimplemented);
        await Error(() => service.Subscribe(new(), null!, null!));
        await Error(() => service.Subscribe(Read, null!, null!), StatusCode.Unimplemented);
    }
}
