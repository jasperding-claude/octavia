import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../l10n/generated/app_localizations.dart';
import 'yaml.dart';

class ConfigDiff extends StatelessWidget {
  const ConfigDiff(this.from, this.to, this.changes, {super.key});
  final int from, to;
  final List<Change> changes;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final added = colors.brightness == Brightness.light
        ? Colors.green.shade900
        : Colors.green.shade200;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('--- v$from\n+++ v$to', style: codeStyle),
        if (changes.isEmpty) Text(AppLocalizations.of(context).unchanged),
        for (final c in changes)
          Text(
            switch (c.kind) {
              'Added' => '+ ${c.entity} ${c.id}',
              'Removed' => '- ${c.entity} ${c.id}',
              _ => '~ ${c.entity} ${c.id}',
            },
            style: codeStyle.copyWith(
              color: switch (c.kind) {
                'Added' => added,
                'Removed' => colors.error,
                _ => colors.primary,
              },
            ),
          ),
      ],
    );
  }
}

Future<bool> confirm(
  BuildContext context,
  String title,
  String action, {
  Widget? content,
}) async {
  final l = AppLocalizations.of(context);
  return await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          scrollable: true,
          title: Text(title),
          content: content,
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: Text(l.cancel),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(action),
            ),
          ],
        ),
      ) ??
      false;
}
