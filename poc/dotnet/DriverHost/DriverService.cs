using System.Threading.Tasks;
using Grpc.Core;
using Octavia.Driver.V1;

namespace Octavia.DriverHost
{
    /// <summary>gRPC front of the host; all work is delegated to the adapter.</summary>
    public class DriverService : Octavia.Driver.V1.Driver.DriverBase
    {
        private readonly PrototypeDriverAdapter _adapter;
        public DriverService(PrototypeDriverAdapter adapter) => _adapter = adapter;

        public override Task<DriverInfo> Describe(Empty request, ServerCallContext context) =>
            Task.FromResult(new DriverInfo
            {
                Id = "octavia.driver-host.dotnet",
                Version = "0.1.0",
                Language = "csharp",
                SupportsWrite = false,
                SupportsSubscribe = false,
                ParamsSchema = "{\"type\":\"object\",\"required\":[\"driver\"],\"properties\":{\"driver\":{\"type\":\"string\",\"enum\":[\"Simulator\"]},\"name\":{\"type\":\"string\"},\"connectionParams\":{\"type\":\"object\"}}}"
            });

        public override Task<ConnectReply> OpenSession(ConnectRequest request, ServerCallContext context) =>
            _adapter.OpenSession(request);

        public override Task<ReadBatchReply> ReadBatch(ReadBatchRequest request, ServerCallContext context) =>
            _adapter.ReadBatch(request);

        public override async Task<Empty> CloseSession(DeviceRef request, ServerCallContext context)
        {
            await _adapter.CloseSession(request.DeviceId);
            return new Empty();
        }
    }
}
