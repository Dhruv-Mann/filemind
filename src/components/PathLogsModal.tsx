import { useState } from 'react';
import { Folder, FolderOpen, History, Loader2, Undo2, X } from 'lucide-react';
import type { FileTransaction } from '../types';
import { errorMessage, undoTransaction } from '../lib/tauri';
import { useEscape } from '../lib/useEscape';

interface PathLogsModalProps {
  isOpen: boolean;
  onClose: () => void;
  transactions: FileTransaction[];
  onUndone: (updated: FileTransaction) => void;
}

const formatTimestamp = (ts: string) => {
  const d = new Date(ts);
  return Number.isNaN(d.getTime()) ? ts : d.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
};

export function PathLogsModal({ isOpen, onClose, transactions, onUndone }: PathLogsModalProps) {
  const [undoingIds, setUndoingIds] = useState<Set<string>>(new Set());
  const [errors, setErrors] = useState<Record<string, string>>({});

  useEscape(isOpen, onClose);
  if (!isOpen) return null;

  const handleUndo = async (id: string) => {
    if (undoingIds.has(id)) return;
    setUndoingIds((prev) => new Set(prev).add(id));
    setErrors((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    try {
      const updated = await undoTransaction(id);
      onUndone(updated);
    } catch (err) {
      setErrors((prev) => ({ ...prev, [id]: errorMessage(err) }));
    } finally {
      setUndoingIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4"
      onClick={(e) => e.target === e.currentTarget && onClose()}
    >
      <div role="dialog" aria-modal="true" className="bg-surface-container border border-outline-variant rounded-xl w-full max-w-2xl max-h-[80vh] flex flex-col shadow-2xl overflow-hidden">
        {/* Header */}
        <div className="px-6 py-4 border-b border-outline-variant flex items-center justify-between bg-surface">
          <div className="flex items-center gap-2">
            <History className="w-5 h-5 text-primary" />
            <h2 className="font-headline-md text-headline-md font-semibold text-on-surface">
              Path Activity Logs ({transactions.length})
            </h2>
          </div>
          <button onClick={onClose} className="text-secondary hover:text-primary transition-colors p-1 rounded cursor-pointer" aria-label="Close">
            <X className="w-5 h-5" />
          </button>
        </div>

        {/* Logs List */}
        <div className="p-6 overflow-y-auto flex-1 space-y-3">
          {transactions.length === 0 ? (
            <div className="text-center py-10 space-y-2 text-on-surface-variant flex flex-col items-center">
              <FolderOpen className="w-9 h-9" />
              <p className="font-body-sm text-body-sm">No file activity logs recorded yet.</p>
            </div>
          ) : (
            transactions.map((tx) => {
              const isUndoing = undoingIds.has(tx.id);
              return (
                <div
                  key={tx.id}
                  className={`bg-surface-container-low border border-outline-variant rounded-lg p-3 space-y-2 transition-all ${
                    tx.undo_status ? 'opacity-50' : ''
                  }`}
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="flex items-center gap-2 font-label-code text-label-code text-[#38BDF8] min-w-0">
                      <Folder className="w-4 h-4 shrink-0" />
                      <span className="truncate">{tx.category_path}</span>
                    </div>
                    <div className="flex items-center gap-2 shrink-0">
                      <span className="text-[11px] font-label-code text-on-surface-variant">{formatTimestamp(tx.timestamp)}</span>
                      {!tx.undo_status ? (
                        <button
                          onClick={() => handleUndo(tx.id)}
                          disabled={isUndoing}
                          className="bg-surface-container-highest hover:bg-secondary-container text-on-surface text-[12px] font-body-sm px-2.5 py-1 rounded transition-colors flex items-center gap-1 cursor-pointer disabled:opacity-50"
                        >
                          {isUndoing ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Undo2 className="w-3.5 h-3.5" />}
                          Undo Move
                        </button>
                      ) : (
                        <span className="text-[11px] font-label-code text-outline px-2 py-0.5 rounded bg-surface-container-lowest">
                          Undone
                        </span>
                      )}
                    </div>
                  </div>

                  {tx.summary && (
                    <p className="font-body-sm text-[13px] text-on-surface-variant italic">"{tx.summary}"</p>
                  )}

                  <div className="font-label-code text-[11px] text-on-surface-variant bg-surface-container-lowest p-2 rounded border border-outline-variant/40 space-y-1">
                    <div className="truncate" title={tx.original_path}>
                      <span className="text-outline">From: </span>
                      <span>{tx.original_path}</span>
                    </div>
                    <div className="truncate text-emerald-400" title={tx.new_path}>
                      <span className="text-outline">To: </span>
                      <span>{tx.new_path}</span>
                    </div>
                  </div>

                  {errors[tx.id] && (
                    <p className="font-body-sm text-[12px] text-red-300 bg-red-500/10 border border-red-500/30 rounded px-2 py-1">
                      Undo failed: {errors[tx.id]}
                    </p>
                  )}
                </div>
              );
            })
          )}
        </div>

        {/* Footer */}
        <div className="px-6 py-3 border-t border-outline-variant bg-surface flex justify-end">
          <button
            onClick={onClose}
            className="bg-surface-container-highest hover:bg-secondary-container text-on-surface font-body-sm text-body-sm px-4 py-1.5 rounded transition-colors cursor-pointer"
          >
            Close Logs
          </button>
        </div>
      </div>
    </div>
  );
}
