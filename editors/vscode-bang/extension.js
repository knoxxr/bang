// VS Code 확장: `bang lsp`에 연결하고(오류 표시·자동 완성·이동·이름 바꾸기·포맷), 실행 명령을 준다.
const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

function executable() {
    return vscode.workspace.getConfiguration('bang').get('executablePath') || 'bang';
}

async function startServer() {
    const server = { command: executable(), args: ['lsp'], transport: TransportKind.stdio };
    client = new LanguageClient('bang', 'Bang', server, {
        documentSelector: [{ language: 'bang' }],
        synchronize: { fileEvents: vscode.workspace.createFileSystemWatcher('**/*.bang') },
    });
    try {
        await client.start();
    } catch (e) {
        client = undefined;
        const open = '설정 열기';
        const message = `언어 서버를 시작하지 못했습니다 (${executable()} lsp): ${e.message}`;
        if ((await vscode.window.showErrorMessage(message, open)) === open) {
            vscode.commands.executeCommand('workbench.action.openSettings', 'bang.executablePath');
        }
    }
}

async function stopServer() {
    const old = client;
    client = undefined;
    await old?.stop();
}

/** 저장한 뒤 터미널 작업으로 `bang <명령> <이 파일>`을 실행한다. */
async function runFile(command) {
    const doc = vscode.window.activeTextEditor?.document;
    if (doc?.languageId !== 'bang') {
        vscode.window.showErrorMessage('.bang 파일을 열어 주세요.');
        return;
    }
    await doc.save();
    // 셸을 거치지 않으므로 경로에 공백이나 특수 문자가 있어도 된다
    const execution = new vscode.ProcessExecution(executable(), [command, doc.fileName]);
    const scope = vscode.workspace.getWorkspaceFolder(doc.uri) ?? vscode.TaskScope.Global;
    const task = new vscode.Task({ type: 'process' }, scope, `${command} ${vscode.workspace.asRelativePath(doc.uri)}`, 'bang', execution);
    await vscode.tasks.executeTask(task);
}

async function activate(context) {
    context.subscriptions.push(
        vscode.commands.registerCommand('bang.runFile', () => runFile('run')),
        vscode.commands.registerCommand('bang.testFile', () => runFile('test')),
        vscode.commands.registerCommand('bang.restartServer', async () => {
            await stopServer();
            await startServer();
        }),
        vscode.workspace.onDidChangeConfiguration(async (e) => {
            if (e.affectsConfiguration('bang.executablePath')) {
                await stopServer();
                await startServer();
            }
        }),
    );
    await startServer();
}

module.exports = { activate, deactivate: stopServer };
