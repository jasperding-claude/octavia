import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

// E1 can resolve this per connection with auth.whoami.
final roleCapabilityProvider = Provider.autoDispose
    .family<RoleCapability, McpClient>((_, client) => RoleCapability(client));

class RoleCapability {
  const RoleCapability(this.client);
  final McpClient client;

  // tools/list is unfiltered. Probe the Engineer threshold without writing.
  Future<bool> isEngineer(Json doc) async {
    try {
      return await client.configValidate(doc);
    } on McpException {
      return false;
    }
  }

  bool get showActions => true;
  bool denied(Object e) =>
      e is ToolException && e.message.contains('insufficient role');
}
