import 'dart:convert';
import 'dart:math';

import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:yaml/yaml.dart';

// MCP transports JSON. Use block collections and JSON-quoted scalar strings
// so values like "true", "01" and multiline plugin parameters round-trip.
String configYaml(Json doc) {
  final out = StringBuffer();
  final plain = RegExp(r'^[a-zA-Z_][a-zA-Z0-9_-]*$');
  String key(String name) =>
      plain.hasMatch(name) &&
          !const {'null', 'true', 'false'}.contains(name.toLowerCase())
      ? name
      : jsonEncode(name);
  void emit(Object? value, String indent, String prefix) {
    out.write('$indent$prefix');
    final next = prefix.isEmpty ? '' : '$indent  ';
    if (value is Map && value.isNotEmpty) {
      if (prefix.isNotEmpty) out.writeln();
      value.forEach((k, v) => emit(v, next, '${key(k)}:'));
    } else if (value is List && value.isNotEmpty) {
      if (prefix.isNotEmpty) out.writeln();
      for (final item in value) {
        emit(item, next, '-');
      }
    } else {
      if (prefix.isNotEmpty) out.write(' ');
      out.writeln(jsonEncode(value));
    }
  }

  emit(doc, '', '');
  return out.toString().trimRight();
}

// Resolve the engine's JSON pointer to the closest existing YAML node.
// Missing required properties point to their parent.
YamlNode locate(YamlNode node, String pointer) {
  for (final part in pointer.split('/').skip(1)) {
    final key = part.replaceAll('~1', '/').replaceAll('~0', '~');
    final index = int.tryParse(key);
    final child = switch (node) {
      YamlMap() => node.nodes[key],
      YamlList() when index != null && index >= 0 && index < node.length =>
        node.nodes[index],
      _ => null,
    };
    if (child == null) break;
    node = child;
  }
  return node;
}

const codeStyle = TextStyle(fontFamily: 'monospace', fontSize: 14, height: 1.5);

class YamlPane extends StatelessWidget {
  const YamlPane(
    this.text, {
    this.controller,
    this.focus,
    this.scroll,
    this.onChanged,
    this.errorLine,
    super.key,
  });
  final String text;
  final TextEditingController? controller;
  final FocusNode? focus;
  final ScrollController? scroll;
  final ValueChanged<String>? onChanged;
  final int? errorLine;

  @override
  Widget build(BuildContext context) {
    final lines = text.split('\n');
    final colors = Theme.of(context).colorScheme;
    final scale = MediaQuery.textScalerOf(context);
    final gutter = Text.rich(
      TextSpan(
        children: [
          for (int n = 1; n <= lines.length; n++)
            TextSpan(
              text: n == 1 ? '1' : '\n$n',
              style: TextStyle(
                color: n == errorLine ? colors.error : colors.outline,
              ),
            ),
        ],
      ),
      style: codeStyle,
      textAlign: TextAlign.end,
    );
    return LayoutBuilder(
      builder: (context, box) {
        final width = lines.fold(
          0,
          (longest, line) => max(longest, line.length),
        );
        return SingleChildScrollView(
          controller: scroll,
          padding: const EdgeInsets.all(12),
          child: SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                ExcludeSemantics(child: gutter),
                const SizedBox(width: 16),
                if (controller == null)
                  SelectionArea(child: Text(text, style: codeStyle))
                else
                  SizedBox(
                    width: max(
                      box.maxWidth - 72,
                      (width + 2) * scale.scale(14),
                    ),
                    child: TextField(
                      controller: controller,
                      focusNode: focus,
                      onChanged: onChanged,
                      style: codeStyle,
                      maxLines: null,
                      readOnly: onChanged == null,
                      autocorrect: false,
                      enableSuggestions: false,
                      smartQuotesType: SmartQuotesType.disabled,
                      smartDashesType: SmartDashesType.disabled,
                      decoration: const InputDecoration.collapsed(
                        hintText: null,
                      ),
                    ),
                  ),
              ],
            ),
          ),
        );
      },
    );
  }
}
