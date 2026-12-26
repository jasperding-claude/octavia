import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:octavia_mcp/octavia_mcp.dart';
import 'package:yaml/yaml.dart';

import '../l10n/generated/app_localizations.dart';
import 'diff.dart';
import 'yaml.dart';

class ConfigEditor extends StatefulWidget {
  const ConfigEditor(this.client, this.current, {super.key});
  final McpClient client;
  final Configuration current;
  @override
  State<ConfigEditor> createState() => _ConfigEditorState();
}

typedef _Issue = ({int line, int column, int offset, String message});

class _ConfigEditorState extends State<ConfigEditor> {
  late Configuration base = widget.current;
  late String original = configYaml(base.doc);
  late final controller = TextEditingController(text: original);
  final focus = FocusNode();
  final scroll = ScrollController();
  Json? validated;
  ChangePlan? plan;
  bool busy = false;
  List<_Issue> issues = [];
  int selected = 0;
  String? failure, draft;
  int? conflict;
  List<Change>? changes;

  @override
  void dispose() {
    controller.dispose();
    focus.dispose();
    scroll.dispose();
    super.dispose();
  }

  void reset() {
    validated = null;
    plan = null;
    issues = [];
    failure = null;
  }

  void jump(int index) {
    setState(() => selected = index);
    final offset = issues[index].offset;
    final line = issues[index].line;
    // The field expands to its full height inside the numbered pane.
    // Reveal the error after the diagnostics panel changes the viewport.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !scroll.hasClients) return;
      final height =
          MediaQuery.textScalerOf(context).scale(codeStyle.fontSize!) *
          codeStyle.height!;
      final target =
          (line - 1) * height - scroll.position.viewportDimension / 3;
      scroll.jumpTo(target.clamp(0.0, scroll.position.maxScrollExtent));
    });
    focus.requestFocus();
    controller.selection = TextSelection(
      baseOffset: offset,
      extentOffset: offset < controller.text.length ? offset + 1 : offset,
    );
  }

  Future<void> validate() async {
    final l = AppLocalizations.of(context);
    reset();
    YamlNode root;
    try {
      root = loadYamlNode(controller.text);
      if (root is! YamlMap) {
        failure = l.invalidDoc;
        return;
      }
      final doc = jsonDecode(jsonEncode(root)) as Json;
      try {
        if (await widget.client.configValidate(doc)) {
          validated = doc;
        } else {
          failure = l.invalidDoc;
        }
      } on ToolException catch (e) {
        // parse_value errors are joined as "/pointer: message, /pointer: message".
        for (final message in e.message.split(RegExp(r', (?=/[^:]*: )'))) {
          final path = RegExp(r'^(/[^:]*): ').firstMatch(message)?.group(1);
          if (path == null) {
            failure = message;
            continue;
          }
          final pos = locate(root, path).span.start;
          issues.add((
            line: pos.line + 1,
            column: pos.column + 1,
            offset: pos.offset,
            message: message,
          ));
        }
      }
    } on YamlException catch (e) {
      final pos = e.span?.start;
      issues.add((
        line: (pos?.line ?? 0) + 1,
        column: (pos?.column ?? 0) + 1,
        offset: pos?.offset ?? 0,
        message: e.message,
      ));
    } on JsonUnsupportedObjectError {
      failure = l.invalidDoc;
    }
    if (mounted && issues.isNotEmpty) jump(0);
  }

  Future<void> run(Future<void> Function() task) async {
    final l = AppLocalizations.of(context);
    setState(() {
      busy = true;
      failure = null;
    });
    try {
      await task();
    } on McpException catch (e) {
      failure = e is ToolException ? e.message : l.configFailed;
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> advance() async {
    if (conflict != null) return run(reload);
    if (validated == null) return run(validate);
    final dryRun = plan == null;
    final l = AppLocalizations.of(context);
    if (!dryRun &&
        (!await confirm(context, l.confirmApply(base.version), l.apply) ||
            !mounted)) {
      return;
    }
    await run(() => apply(dryRun));
  }

  Future<void> apply(bool dryRun) async {
    try {
      final result = await widget.client.configApply(
        validated!,
        baseVersion: base.version,
        dryRun: dryRun,
      );
      if (!mounted) return;
      if (result is ChangePlan) {
        plan = result;
      } else {
        Navigator.pop(context, true);
      }
    } on ToolException catch (e) {
      final match = RegExp(r'baseVersion conflict, current (\d+)')
          .firstMatch(e.message);
      if (match == null) rethrow;
      conflict = int.parse(match.group(1)!);
      reset();
      changes = await widget.client.configDiff(base.version, conflict!);
    }
  }

  Future<void> reload() async {
    final current = await widget.client.configGet();
    if (!mounted) return;
    draft = controller.text;
    base = current;
    controller.text = original = configYaml(current.doc);
    conflict = null;
    changes = null;
    reset();
  }

  Future<void> leave() async {
    final l = AppLocalizations.of(context);
    if (await confirm(context, l.discardPrompt, l.discard) && mounted) {
      Navigator.pop(context, true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final colors = Theme.of(context).colorScheme;
    final dirty = controller.text != original || draft != null;
    return PopScope<bool>(
      canPop: !dirty && !busy,
      onPopInvokedWithResult: (popped, _) {
        if (!popped && !busy) leave();
      },
      child: Scaffold(
        appBar: AppBar(title: Text('${l.editYaml} · v${base.version}')),
        body: SafeArea(
          child: LayoutBuilder(
            builder: (context, box) => Column(
              children: [
                Expanded(
                  child: YamlPane(
                    controller.text,
                    controller: controller,
                    focus: focus,
                    scroll: scroll,
                    errorLine: issues.isEmpty ? null : issues[selected].line,
                    onChanged: busy ? null : (_) => setState(reset),
                  ),
                ),
                if (busy) const LinearProgressIndicator(),
                ConstrainedBox(
                  constraints: BoxConstraints(maxHeight: box.maxHeight * 0.42),
                  child: SingleChildScrollView(
                    child: Column(
                      children: [
                        if (failure != null)
                          Text(failure!, style: TextStyle(color: colors.error)),
                        for (final (index, issue) in issues.indexed)
                          TextButton(
                            onPressed: () => jump(index),
                            child: Text(
                              '${l.location(issue.column, issue.line)} · ${issue.message}',
                              style: TextStyle(color: colors.error),
                            ),
                          ),
                        if (conflict != null) ...[
                          Text(
                            l.conflict(conflict!),
                            style: TextStyle(color: colors.error),
                          ),
                          if (changes != null)
                            ConfigDiff(base.version, conflict!, changes!),
                        ],
                        if (draft != null)
                          ExpansionTile(
                            title: Text(l.draft),
                            children: [
                              SelectableText(draft!, style: codeStyle),
                            ],
                          ),
                        if (plan case final p?) ...[
                          Text(
                            l.planTitle,
                            style: Theme.of(context).textTheme.titleMedium,
                          ),
                          if (p.requiresEngineRestart) Text(l.restartEngine),
                          if (p.actions.isEmpty && !p.requiresEngineRestart)
                            Text(l.noActions),
                          for (final a in p.actions)
                            Text('${l.planAction(a.action)} · ${a.target}'),
                          Text(l.pointImpact),
                        ],
                      ],
                    ),
                  ),
                ),
                FilledButton(
                  onPressed: busy ? null : advance,
                  child: Text(
                    conflict != null
                        ? l.reload
                        : validated == null
                        ? l.validate
                        : plan == null
                        ? l.dryRun
                        : l.apply,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
