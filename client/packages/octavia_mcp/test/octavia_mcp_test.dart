import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:test/test.dart';

void main() {
  test('c0_01 constructs a client without Flutter', () {
    expect(McpClient(), isA<McpClient>());
  });
}
