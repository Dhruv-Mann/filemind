import { useState, useEffect, useCallback, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';
import { getVersion } from '@tauri-apps/api/app';
import { Folder, HelpCircle, Loader2, Settings, Sparkles, X } from 'lucide-react';
import { PathLogsModal } from './components/PathLogsModal';
import { SettingsModal } from './components/SettingsModal';
import { HelpModal } from './components/HelpModal';
import type { FileErrorEvent, FileTransaction, ModelInfo } from './types';
import {
  errorMessage,
  getTransactions,
  getModelInfo,
  runBatchProcessing,
  setWatchDirectory,
  openExternalUrl,
} from './lib/tauri';

const STATUS_POLL_MS = 10_000;

type Notice = { kind: 'error' | 'info'; text: string } | null;

const fileName = (path: string) => path.split(/[\\/]/).pop() || path;

export default function App() {
  const [folderPath, setFolderPath] = useState('');
  const [activeFolder, setActiveFolder] = useState('');
  const [transactions, setTransactions] = useState<FileTransaction[]>([]);
  const [isProcessing, setIsProcessing] = useState(false);
  const [modelInfo, setModelInfo] = useState<ModelInfo | null>(null);
  const [statusChecked, setStatusChecked] = useState(false);
  const [appVersion, setAppVersion] = useState('');
  const [notice, setNotice] = useState<Notice>(null);

  // Modals state
  const [isLogsOpen, setIsLogsOpen] = useState(false);
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const [isHelpOpen, setIsHelpOpen] = useState(false);

  // Only pre-fill the input once, so polling never overwrites what the user is typing.
  const folderInitialized = useRef(false);

  const refreshTransactions = useCallback(async () => {
    const txs = await getTransactions();
    if (Array.isArray(txs)) setTransactions(txs);
  }, []);

  const refreshStatus = useCallback(async () => {
    const info = await getModelInfo();
    setStatusChecked(true);
    setModelInfo(info);
    if (info?.watch_dir) {
      setActiveFolder(info.watch_dir);
      if (!folderInitialized.current) {
        folderInitialized.current = true;
        setFolderPath(info.watch_dir);
      }
    }
  }, []);

  useEffect(() => {
    refreshTransactions();
    refreshStatus();
    getVersion().then(setAppVersion).catch(() => setAppVersion(''));

    const statusTimer = window.setInterval(refreshStatus, STATUS_POLL_MS);

    // Moves made by the MCP server (a separate process) only show up via the ledger.
    const onFocus = () => {
      refreshTransactions();
      refreshStatus();
    };
    window.addEventListener('focus', onFocus);

    // Real-time events from the Rust backend. Swallow registration errors so a missing
    // permission can never surface as an unhandled promise rejection.
    const unlistenProcessed = listen<FileTransaction>('file-processed', (event) => {
      const tx = event.payload;
      if (!tx) return;
      setTransactions((prev) => (prev.some((t) => t.id === tx.id) ? prev : [tx, ...prev]));
    }).catch((err) => {
      console.error('Failed to subscribe to file-processed events:', err);
      return undefined;
    });

    const unlistenErrors = listen<FileErrorEvent>('file-error', (event) => {
      const { path, error } = event.payload ?? {};
      if (path && error) {
        setNotice({ kind: 'error', text: `Could not organize ${fileName(path)}: ${error}` });
      }
    }).catch((err) => {
      console.error('Failed to subscribe to file-error events:', err);
      return undefined;
    });

    return () => {
      window.clearInterval(statusTimer);
      window.removeEventListener('focus', onFocus);
      unlistenProcessed.then((fn) => fn?.());
      unlistenErrors.then((fn) => fn?.());
    };
  }, [refreshStatus, refreshTransactions]);

  /** Validate + activate the folder typed by the user. Returns false on error. */
  const applyFolder = async (): Promise<boolean> => {
    const requested = folderPath.trim();
    if (requested && requested === activeFolder) return true;
    try {
      const applied = await setWatchDirectory(requested);
      setActiveFolder(applied);
      setFolderPath(applied);
      return true;
    } catch (err) {
      setNotice({ kind: 'error', text: errorMessage(err) });
      return false;
    }
  };

  const handleFolderKeyDown = async (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== 'Enter' || isProcessing) return;
    if (await applyFolder()) {
      setNotice({ kind: 'info', text: 'Folder saved. New files will be organized automatically.' });
    }
  };

  const handleStartCategorizing = async () => {
    if (isProcessing) return;
    setNotice(null);
    setIsProcessing(true);
    try {
      if (!(await applyFolder())) return;

      const summary = await runBatchProcessing();
      if (summary.total === 0) {
        setNotice({ kind: 'info', text: 'No files to organize in this folder.' });
      } else if (summary.failed > 0) {
        setNotice({
          kind: 'error',
          text: `Organized ${summary.moved} of ${summary.total} files; ${summary.failed} failed. ${summary.first_error ?? ''}`.trim(),
        });
      } else {
        const skipped = summary.skipped > 0 ? ` (${summary.skipped} skipped)` : '';
        setNotice({ kind: 'info', text: `Organized ${summary.moved} of ${summary.total} files${skipped}.` });
      }
    } catch (err) {
      setNotice({ kind: 'error', text: errorMessage(err) });
    } finally {
      await refreshTransactions();
      setIsProcessing(false);
    }
  };

  const handleUndone = (updated: FileTransaction) => {
    setTransactions((prev) => prev.map((t) => (t.id === updated.id ? { ...t, ...updated } : t)));
  };

  const ollamaReady = !!modelInfo?.available && !!modelInfo?.model_installed;
  const statusDotClass = !statusChecked
    ? 'bg-neutral-500'
    : ollamaReady
      ? 'bg-[#10b981] animate-pulse'
      : modelInfo?.available
        ? 'bg-amber-400'
        : 'bg-red-500';
  const statusText = !statusChecked
    ? 'Checking Ollama…'
    : !modelInfo
      ? 'Ollama: status unavailable'
      : !modelInfo.available
        ? `Ollama: Not running (${modelInfo.base_url})`
        : !modelInfo.model_installed
          ? `Ollama: Model "${modelInfo.model}" not installed — run: ollama pull ${modelInfo.model}`
          : `Ollama: Connected (${modelInfo.model})`;

  const backendProblem = modelInfo?.db_error
    ? `Undo ledger unavailable — automatic organizing is disabled: ${modelInfo.db_error}`
    : modelInfo?.watcher_error
      ? `Folder watcher is not running: ${modelInfo.watcher_error}`
      : null;

  const activeCount = transactions.filter((t) => !t.undo_status).length;

  return (
    <div className="h-full flex flex-col bg-background text-on-background selection:bg-primary-container selection:text-on-primary-container min-h-screen">
      {/* TopNavBar */}
      <header className="bg-surface border-b border-outline-variant flex justify-between items-center w-full px-6 h-16 shrink-0 fixed top-0 z-40">
        <div className="flex items-center">
          <span className="text-headline-md font-headline-md font-semibold text-on-surface">Filemind</span>
        </div>
        <div className="flex items-center gap-4">
          <button
            onClick={() => setIsSettingsOpen(true)}
            className="text-secondary hover:bg-surface-container transition-colors p-2 rounded cursor-pointer active:opacity-80 flex items-center justify-center"
            title="Settings"
            aria-label="Settings"
          >
            <Settings className="w-5 h-5" />
          </button>
          <button
            onClick={() => setIsHelpOpen(true)}
            className="text-secondary hover:bg-surface-container transition-colors p-2 rounded cursor-pointer active:opacity-80 flex items-center justify-center"
            title="Help"
            aria-label="Help"
          >
            <HelpCircle className="w-5 h-5" />
          </button>
        </div>
      </header>

      {/* Main Content Canvas */}
      <main className="flex-1 flex flex-col items-center justify-center mt-16 mb-[60px] px-6 py-6">
        <div className="w-full max-w-[600px] flex flex-col items-center text-center">
          <h1 className="font-display text-display text-on-surface mb-2">Organize your files</h1>
          <p className="font-body-lg text-body-lg text-on-surface-variant mb-8">
            Choose the folder to organize. New files in it are sorted automatically while Filemind is open.
          </p>

          {/* Input Group */}
          <div className="w-full flex flex-col items-start mb-8">
            <label className="font-body-sm text-body-sm text-on-surface-variant mb-1 ml-2" htmlFor="folderPath">
              Target Folder
            </label>

            <div className="w-full relative flex items-center">
              <Folder className="absolute left-3 text-outline z-10 w-5 h-5" />
              <input
                id="folderPath"
                type="text"
                value={folderPath}
                onChange={(e) => setFolderPath(e.target.value)}
                onKeyDown={handleFolderKeyDown}
                disabled={isProcessing}
                spellCheck={false}
                placeholder="e.g., C:\Users\Name\Downloads"
                className="w-full bg-surface-container-lowest border border-outline-variant rounded h-12 pl-10 pr-4 py-2 font-body-sm text-body-sm text-on-surface placeholder-on-surface-variant focus:border-primary focus:ring-1 focus:ring-primary focus:outline-none transition-colors disabled:opacity-60"
              />
            </div>
            {activeFolder && folderPath.trim() !== activeFolder && (
              <p className="font-body-sm text-[12px] text-outline mt-1 ml-2 text-left">
                Currently watching: {activeFolder} — press Enter or Start to switch.
              </p>
            )}
          </div>

          {/* Primary Action Button */}
          <button
            onClick={handleStartCategorizing}
            disabled={isProcessing}
            className="bg-blue-600 text-white hover:bg-blue-700 active:brightness-90 transition-all rounded px-8 h-12 font-body-sm text-body-sm font-medium flex items-center justify-center gap-2 shadow-sm w-[280px] cursor-pointer disabled:opacity-60 disabled:cursor-not-allowed"
          >
            {isProcessing ? <Loader2 className="w-[18px] h-[18px] animate-spin" /> : <Sparkles className="w-[18px] h-[18px]" />}
            {isProcessing ? 'Categorizing...' : 'Start Categorizing'}
          </button>

          {/* Status Bar */}
          <div className="mt-6 flex items-center gap-2 max-w-full">
            <span className={`w-2 h-2 shrink-0 rounded-full ${statusDotClass}`} />
            <span className="font-body-sm text-body-sm text-on-surface-variant break-words">{statusText}</span>
          </div>

          {backendProblem && (
            <div className="mt-4 w-full rounded border border-red-500/40 bg-red-500/10 px-3 py-2 text-left font-body-sm text-[13px] text-red-300">
              {backendProblem}
            </div>
          )}

          {notice && (
            <div
              role="status"
              className={`mt-4 w-full rounded border px-3 py-2 text-left font-body-sm text-[13px] flex items-start gap-2 ${
                notice.kind === 'error'
                  ? 'border-red-500/40 bg-red-500/10 text-red-300'
                  : 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
              }`}
            >
              <span className="flex-1 break-words">{notice.text}</span>
              <button onClick={() => setNotice(null)} className="shrink-0 opacity-70 hover:opacity-100 cursor-pointer" aria-label="Dismiss">
                <X className="w-4 h-4" />
              </button>
            </div>
          )}
        </div>
      </main>

      {/* Footer */}
      <footer className="bg-surface border-t border-outline-variant fixed bottom-0 w-full flex justify-between items-center px-6 py-2 h-[60px] z-40">
        <div className="flex items-center gap-6">
          <span className="font-body-sm text-body-sm text-on-surface-variant cursor-default flex items-center gap-2">
            <span className="w-2 h-2 rounded-full bg-blue-500 opacity-80" />
            {appVersion ? `v${appVersion} • ` : ''}
            {isProcessing ? 'Categorizing files...' : modelInfo?.watcher_active ? 'Watching for new files' : 'Ready'}
            {activeCount > 0 && ` • ${activeCount} organized`}
          </span>
        </div>
        <div className="flex items-center gap-5">
          <button
            onClick={() => openExternalUrl('https://github.com/Dhruv-Mann/filemind')}
            className="font-body-sm text-body-sm text-on-surface-variant hover:text-primary transition-colors flex items-center gap-1.5 cursor-pointer group bg-transparent border-0 p-0"
          >
            <svg className="w-4 h-4 fill-on-surface-variant group-hover:fill-primary transition-colors shrink-0" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M12 0C5.37 0 0 5.37 0 12c0 5.31 3.435 9.795 8.205 11.385.6.105.825-.255.825-.57 0-.285-.015-1.23-.015-2.235-3.015.555-3.795-.735-4.035-1.41-.135-.345-.72-1.41-1.23-1.695-.42-.225-1.02-.78-.015-.795.945-.015 1.62.87 1.845 1.23 1.08 1.815 2.805 1.305 3.495.99.105-.78.42-1.305.765-1.605-2.67-.3-5.46-1.335-5.46-5.925 0-1.305.465-2.385 1.23-3.225-.12-.3-.54-1.53.12-3.18 0 0 1.005-.315 3.3 1.23.96-.27 1.98-.405 3-.405s2.04.135 3 .405c2.295-1.56 3.3-1.23 3.3-1.23.66 1.65.24 2.88.12 3.18.765.84 1.23 1.905 1.23 3.225 0 4.605-2.805 5.625-5.475 5.925.435.375.81 1.095.81 2.22 0 1.605-.015 2.895-.015 3.3 0 .315.225.69.825.57A12.02 12.02 0 0024 12c0-6.63-5.37-12-12-12z" />
            </svg>
            <span>Documentation</span>
          </button>

          <button
            onClick={() => setIsLogsOpen(true)}
            className="font-body-sm text-body-sm text-on-surface-variant hover:text-primary transition-colors cursor-pointer"
          >
            Activity Logs ({transactions.length})
          </button>
        </div>
      </footer>

      {/* Modals & Drawers */}
      <PathLogsModal
        isOpen={isLogsOpen}
        onClose={() => setIsLogsOpen(false)}
        transactions={transactions}
        onUndone={handleUndone}
      />
      <SettingsModal isOpen={isSettingsOpen} onClose={() => setIsSettingsOpen(false)} modelInfo={modelInfo} />
      <HelpModal isOpen={isHelpOpen} onClose={() => setIsHelpOpen(false)} />
    </div>
  );
}
