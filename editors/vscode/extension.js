//! Dyad VS Code 插件入口：启动 `dyad lsp`（stdio）并连接。
//!
//! 服务器路径：设置 `dyad.server.path`（默认 PATH 中的 `dyad`）。
//! 本插件不打包 dyad 二进制——先 `cargo build --release` 并确保 `dyad` 在 PATH。

const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

function activate(context) {
  const config = vscode.workspace.getConfiguration('dyad');
  const serverPath = config.get('server.path', 'dyad');

  const serverOptions = {
    command: serverPath,
    args: ['lsp'],
    transport: TransportKind.stdio,
  };

  const clientOptions = {
    documentSelector: [
      { scheme: 'file', language: 'dyad' },
      { scheme: 'untitled', language: 'dyad' },
    ],
  };

  client = new LanguageClient(
    'dyadLsp',
    'Dyad Language Server',
    serverOptions,
    clientOptions
  );

  context.subscriptions.push(client);
  client.start();
}

function deactivate() {
  if (client) {
    return client.stop();
  }
  return undefined;
}

module.exports = { activate, deactivate };
