using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;
using IndustrialDataCollection.Drivers;
using IndustrialDataCollection.Models;
using Newtonsoft.Json.Linq;
using Octavia.Driver.V1;

namespace Octavia.DriverHost
{
    /// <summary>
    /// Adapts the prototype's IDriver interface (ConnectAsync / ReadAsync per point)
    /// to Octavia's batch contract (OpenSession / ReadBatch). New drivers are registered
    /// in <see cref="Factories"/>; their source stays exactly as in the prototype.
    /// </summary>
    public class PrototypeDriverAdapter
    {
        private static readonly Dictionary<string, Func<IDriver>> Factories = new(StringComparer.OrdinalIgnoreCase)
        {
            ["Simulator"] = () => new SimulatorDriver(),
        };

        private class Session
        {
            public IDriver Driver;
            public DeviceConfig Config;
            public readonly ConcurrentDictionary<uint, DataPoint> Points = new();
            public readonly SemaphoreSlim Gate = new(1, 1);
        }

        private readonly ConcurrentDictionary<string, Session> _sessions = new();

        public async Task<ConnectReply> OpenSession(ConnectRequest req)
        {
            var p = JObject.Parse(string.IsNullOrEmpty(req.ParamsJson) ? "{}" : req.ParamsJson);
            var kind = (string)p["driver"] ?? "Simulator";
            if (!Factories.TryGetValue(kind, out var factory))
                return new ConnectReply { Ok = false, Message = $"unknown prototype driver '{kind}'" };

            var cfg = new DeviceConfig { Id = req.DeviceId, Name = (string)p["name"] ?? req.DeviceId, DriverType = kind };
            if (p["connectionParams"] is JObject cp)
                foreach (var kv in cp) cfg.ConnectionParams[kv.Key] = kv.Value?.ToString();

            var driver = factory();
            bool ok = await driver.ConnectAsync(cfg);
            if (_sessions.TryRemove(req.DeviceId, out var old)) old.Driver.Dispose();
            _sessions[req.DeviceId] = new Session { Driver = driver, Config = cfg };
            return new ConnectReply { Ok = ok, Message = ok ? "connected" : "connect failed" };
        }

        public async Task<ReadBatchReply> ReadBatch(ReadBatchRequest req)
        {
            if (!_sessions.TryGetValue(req.DeviceId, out var s))
                throw new Grpc.Core.RpcException(new Grpc.Core.Status(Grpc.Core.StatusCode.NotFound, "no session for device"));

            var reply = new ReadBatchReply();
            await s.Gate.WaitAsync();
            try
            {
                foreach (var pr in req.Points)
                {
                    var dp = s.Points.GetOrAdd(pr.Handle, _ => new DataPoint
                    {
                        Name = pr.Name,
                        Address = pr.Address,
                        DataType = string.IsNullOrEmpty(pr.DataType) ? "float" : pr.DataType,
                    });
                    long ts = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
                    try
                    {
                        var v = await s.Driver.ReadAsync(dp);
                        reply.Samples.Add(new Sample { Handle = pr.Handle, Value = Convert.ToDouble(v), SourceTsMs = ts, Quality = 0 });
                    }
                    catch (Exception ex)
                    {
                        reply.Samples.Add(new Sample { Handle = pr.Handle, Value = double.NaN, SourceTsMs = ts, Quality = 2 });
                        reply.Error = ex.Message;
                    }
                }
            }
            finally { s.Gate.Release(); }
            return reply;
        }

        public async Task CloseSession(string deviceId)
        {
            if (_sessions.TryRemove(deviceId, out var s))
            {
                await s.Driver.DisconnectAsync();
                s.Driver.Dispose();
            }
        }
    }
}
