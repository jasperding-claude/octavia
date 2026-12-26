import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/generated/app_localizations.dart';
import 'servers.dart';
import 'session.dart';

Future<void> editServer(BuildContext context, [Server? server]) =>
    showDialog<void>(context: context, builder: (_) => _Editor(server));

class _Editor extends ConsumerStatefulWidget {
  const _Editor(this.server);
  final Server? server;
  @override
  ConsumerState<_Editor> createState() => _EditorState();
}

class _EditorState extends ConsumerState<_Editor> {
  final form = GlobalKey<FormState>();
  late final name = TextEditingController(text: widget.server?.name);
  final address = TextEditingController(), token = TextEditingController();
  bool busy = false;
  Object? error;
  @override
  void dispose() {
    name.dispose();
    address.dispose();
    token.dispose();
    super.dispose();
  }

  Future<void> save() async {
    if (busy || !form.currentState!.validate()) return;
    setState(() {
      busy = true;
      error = null;
    });
    final servers = ref.read(serversProvider.notifier);
    final server = widget.server;
    try {
      if (server == null) {
        await servers.add(name.text, address.text, token.text);
      } else {
        await servers.edit(server.address, name.text, token.text);
        if (mounted && token.text.isNotEmpty) {
          ref.invalidate(sessionProvider(server.address));
        }
      }
      if (mounted) Navigator.pop(context);
    } catch (e) {
      if (mounted) {
        setState(() {
          busy = false;
          error = e;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = AppLocalizations.of(context);
    final server = widget.server;
    return AlertDialog(
      scrollable: true,
      title: Text(server == null ? l.addServer : l.editServer),
      content: SizedBox(
        width: 400,
        child: Form(
          key: form,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              TextFormField(
                controller: name,
                autofocus: true,
                decoration: InputDecoration(labelText: l.serverName),
                validator: (v) => v!.trim().isEmpty ? l.requiredName : null,
              ),
              const SizedBox(height: 12),
              if (server == null)
                TextFormField(
                  controller: address,
                  keyboardType: TextInputType.url,
                  decoration: InputDecoration(
                    labelText: l.address,
                    errorMaxLines: 3,
                  ),
                  validator: (v) {
                    final uri = normalizeAddress(v!);
                    if (uri == null) return l.invalidAddress;
                    return ref
                            .read(serversProvider)
                            .requireValue
                            .any((s) => s.address == uri)
                        ? l.duplicate
                        : null;
                  },
                )
              else
                Text(server.address),
              const SizedBox(height: 12),
              TextFormField(
                controller: token,
                obscureText: true,
                autocorrect: false,
                enableSuggestions: false,
                decoration: InputDecoration(
                  labelText: l.token,
                  helperText: server == null ? null : l.keepToken,
                  helperMaxLines: 2,
                  errorMaxLines: 2,
                ),
                validator: (v) => server != null && v!.isEmpty || validToken(v!)
                    ? null
                    : l.invalidToken,
                onFieldSubmitted: (_) => save(),
              ),
              if (kIsWeb) Text(l.webToken),
              if (error != null)
                Text(
                  error is TimeoutException ? l.storageTimeout : l.storageError,
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: busy ? null : () => Navigator.pop(context),
          child: Text(l.cancel),
        ),
        FilledButton(onPressed: busy ? null : save, child: Text(l.save)),
      ],
    );
  }
}
