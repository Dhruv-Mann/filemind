import { Settings, X } from 'lucide-react';
import type { ModelInfo } from '../types';
import { useEscape } from '../lib/useEscape';

interface SettingsModalProps {
  isOpen: boolean;
  onClose: () => void;
  modelInfo: ModelInfo | null;
}

export function SettingsModal({ isOpen, onClose, modelInfo }: SettingsModalProps) {
  useEscape(isOpen, onClose);
  if (!isOpen) return null;

  return (
    <div
      className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4"
      onClick={(e) => e.target === e.currentTarget && onClose()}
    >
      <div role="dialog" aria-modal="true" className="bg-surface-container border border-outline-variant rounded-xl w-full max-w-md p-6 shadow-2xl space-y-5">
        <div className="flex items-center justify-between border-b border-outline-variant pb-3">
          <div className="flex items-center gap-2">
            <Settings className="w-5 h-5 text-primary" />
            <h2 className="font-headline-md text-headline-md font-semibold text-on-surface">Organizer Settings</h2>
          </div>
          <button onClick={onClose} className="text-secondary hover:text-primary transition-colors p-1 rounded cursor-pointer" aria-label="Close">
            <X className="w-5 h-5" />
          </button>
        </div>

        <div className="space-y-4 font-body-sm text-body-sm">
          <div className="space-y-1">
            <label className="text-on-surface-variant block">Active Local Ollama LLM Model</label>
            <div className="w-full bg-surface-container-lowest border border-outline-variant rounded h-10 px-3 font-body-sm text-on-surface flex items-center select-text">
              {modelInfo?.model || 'qwen3.5:4b'}
            </div>
            <p className="text-[12px] text-outline">
              Runs 100% locally on {modelInfo?.base_url || 'http://localhost:11434'} — change via{' '}
              <code className="font-mono bg-surface-container px-1 rounded">OLLAMA_MODEL</code> /{' '}
              <code className="font-mono bg-surface-container px-1 rounded">OLLAMA_BASE_URL</code> environment variables.
            </p>
          </div>

          <div className="space-y-1 pt-2">
            <label className="text-on-surface-variant block">Debounce Delay</label>
            <div className="bg-surface-container-lowest border border-outline-variant rounded p-2.5 font-label-code text-label-code text-on-surface">
              4.0 Seconds (waits for downloads to finish)
            </div>
          </div>

          <div className="space-y-1">
            <label className="text-on-surface-variant block">Database Engine</label>
            <div className="bg-surface-container-lowest border border-outline-variant rounded p-2.5 font-label-code text-label-code text-on-surface">
              SQLite WAL Mode (rusqlite)
            </div>
          </div>
        </div>

        <div className="pt-3 border-t border-outline-variant flex justify-end">
          <button
            onClick={onClose}
            className="bg-blue-600 hover:bg-blue-700 text-white font-body-sm text-body-sm px-5 py-2 rounded transition-colors cursor-pointer"
          >
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
