import 'package:flutter/foundation.dart';
import 'package:intl/intl.dart' show DateFormat;
import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';

import '../l10n/generated/app_localizations.dart';
import 'feed.dart';

typedef WritePoint = Future<bool> Function(String, Object);

class PointTable extends StatelessWidget {
  const PointTable(
    this.feed,
    this.selected,
    this.toggle, {
    this.write,
    this.onCellBuild,
    super.key,
  });
  final LiveFeed feed;
  final Set<String> selected;
  final ValueChanged<String> toggle;
  final WritePoint? write;
  final void Function(String, String)? onCellBuild;

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final time = DateFormat('MM-dd HH:mm:ss.SSS');
    return LayoutBuilder(
      builder: (context, box) {
        final compact = box.maxWidth < 680;
        final writable = write != null && feed.device.write;
        Widget line(List<Widget> cells) => Row(
          children: [
            for (final (i, cell) in cells.indexed)
              Expanded(flex: const [4, 3, 2, 2, 5][i], child: cell),
          ],
        );
        return Column(
          children: [
            if (!compact)
              Padding(
                padding: EdgeInsets.fromLTRB(48, 6, writable ? 48 : 8, 6),
                child: line([
                  for (final h in [
                    l.pointName,
                    l.reading,
                    l.unit,
                    l.quality,
                    l.timestamp,
                  ])
                    Text(h, style: Theme.of(context).textTheme.labelMedium),
                ]),
              ),
            Expanded(
              child: ListView.builder(
                key: ValueKey(feed.device.id),
                itemExtent: compact ? 88 : 52,
                itemCount: feed.device.points.length,
                addAutomaticKeepAlives: false,
                itemBuilder: (context, index) {
                  final p = feed.device.points[index], r = feed[p.id];
                  final checked = selected.contains(p.id);
                  final enabled =
                      checked ||
                      (selected.length < 8 &&
                          !['str', 'string'].contains(p.type));
                  Widget label(String text) =>
                      Text(text, maxLines: 1, overflow: TextOverflow.ellipsis);
                  Widget cell<T>(
                    String field,
                    ValueListenable<T> source,
                    String Function(T) format,
                  ) => RepaintBoundary(
                    child: ValueListenableBuilder(
                      valueListenable: source,
                      builder: (_, v, _) {
                        onCellBuild?.call(p.id, field);
                        return label(format(v));
                      },
                    ),
                  );
                  final name = label(p.name.isEmpty ? p.id : p.name);
                  final value = cell(
                    'value',
                    r.value,
                    (v) => v?.toString() ?? '—',
                  );
                  final unit = label(p.unit ?? '');
                  final quality = cell(
                    'quality',
                    r.quality,
                    (v) => '${compact ? '${l.quality} ' : ''}${v ?? '—'}',
                  );
                  final stamp = cell(
                    'ts',
                    r.timestamp,
                    (v) => v == null
                        ? '—'
                        : time.format(DateTime.fromMillisecondsSinceEpoch(v)),
                  );
                  return Row(
                    children: [
                      Tooltip(
                        message: l.selectPoints,
                        child: Checkbox(
                          value: checked,
                          onChanged: enabled ? (_) => toggle(p.id) : null,
                        ),
                      ),
                      Expanded(
                        child: compact
                            ? Column(
                                mainAxisAlignment: MainAxisAlignment.center,
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  name,
                                  Row(
                                    children: [
                                      Expanded(flex: 2, child: value),
                                      Expanded(child: unit),
                                      Expanded(flex: 2, child: quality),
                                    ],
                                  ),
                                  stamp,
                                ],
                              )
                            : line([name, value, unit, quality, stamp]),
                      ),
                      if (writable)
                        SizedBox(
                          width: 48,
                          child: p.address == '_fault'
                              ? null
                              : IconButton(
                                  tooltip: l.write,
                                  icon: const Icon(Icons.edit_outlined),
                                  onPressed: () => _edit(context, p, write!),
                                ),
                        ),
                    ],
                  );
                },
              ),
            ),
          ],
        );
      },
    );
  }
}

Object? _parse(Point p, String input) {
  if (['str', 'string'].contains(p.type)) return input;
  final s = input.trim();
  if (p.type == 'bool') return bool.tryParse(s, caseSensitive: false);
  if (['int', 'i64'].contains(p.type)) return int.tryParse(s);
  final v = double.tryParse(s);
  return v != null && v.isFinite ? v : null;
}

Future<void> _edit(BuildContext context, Point p, WritePoint write) async {
  final l = AppLocalizations.of(context);
  final form = GlobalKey<FormState>();
  Object? value;
  final next = await showDialog<bool>(
    context: context,
    builder: (dialog) => AlertDialog(
      title: Text('${l.write} · ${p.id}'),
      content: Form(
        key: form,
        child: TextFormField(
          autofocus: true,
          decoration: InputDecoration(labelText: l.reading, hintText: p.type),
          validator: (s) {
            value = _parse(p, s ?? '');
            return value == null ? l.invalidValue(p.type) : null;
          },
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(dialog),
          child: Text(l.cancel),
        ),
        FilledButton(
          onPressed: () {
            if (form.currentState!.validate()) Navigator.pop(dialog, true);
          },
          child: Text(l.write),
        ),
      ],
    ),
  );
  if (next != true || !context.mounted) return;
  final yes = await showDialog<bool>(
    context: context,
    builder: (dialog) => AlertDialog(
      title: Text(l.confirmWrite(p.id, value.toString())),
      scrollable: true,
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(dialog),
          child: Text(l.cancel),
        ),
        FilledButton(
          style: FilledButton.styleFrom(
            backgroundColor: Theme.of(dialog).colorScheme.error,
          ),
          onPressed: () => Navigator.pop(dialog, true),
          child: Text(l.write),
        ),
      ],
    ),
  );
  if (yes != true || !context.mounted) return;
  final messenger = ScaffoldMessenger.of(context);
  var ok = false;
  try {
    ok = await write(p.id, value!);
  } on Exception {
    ok = false;
  }
  if (messenger.mounted) {
    messenger.showSnackBar(
      SnackBar(content: Text(ok ? l.writeOk : l.writeFailed)),
    );
  }
}
