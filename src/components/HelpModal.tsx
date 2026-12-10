import { HelpCircle, X } from 'lucide-react';
import { useEscape } from '../lib/useEscape';

interface HelpModalProps {
  isOpen: boolean;
  onClose: () => void;
}

export function HelpModal({ isOpen, onClose }: HelpModalProps) {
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
            <HelpCircle className="w-5 h-5 text-primary" />
            <h2 className="font-headline-md text-headline-md font-semibold text-on-surface">Filemind Help &amp; Guide</h2>
          </div>
          <button onClick={onClose} className="text-secondary hover:text-primary transition-colors p-1 rounded cursor-pointer" aria-label="Close">
            <X className="w-5 h-5" />
          </button>
        </div>

        <div className="space-y-3 font-body-sm text-body-sm text-on-surface-variant">
          <div className="space-y-1">
            <h4 className="text-on-surface font-semibold">1. How Categorization Works</h4>
            <p className="text-[13px] leading-relaxed">
              Filemind extracts text from your documents (PDF, DOCX, TXT, MD and more) and asks your local Ollama model to
              pick a category folder. Files the model is unsure about (confidence below 70%) go to <code>_Needs_Review</code>.
              If Ollama is not running, files are left where they are.
            </p>
          </div>

          <div className="space-y-1">
            <h4 className="text-on-surface font-semibold">2. 1-Click Undo</h4>
            <p className="text-[13px] leading-relaxed">
              Every move is recorded in a local SQLite ledger. Open <strong>Activity Logs</strong> to inspect or undo any move.
              Undo never overwrites a file — if the original name is taken, the restored file gets a number suffix.
            </p>
          </div>

          <div className="space-y-1">
            <h4 className="text-on-surface font-semibold">3. Privacy Guarantee</h4>
            <p className="text-[13px] leading-relaxed">100% local operation. No files or text ever leave your computer.</p>
          </div>
        </div>

        <div className="pt-3 border-t border-outline-variant flex justify-end">
          <button
            onClick={onClose}
            className="bg-surface-container-highest hover:bg-secondary-container text-on-surface font-body-sm text-body-sm px-5 py-2 rounded transition-colors cursor-pointer"
          >
            Got It
          </button>
        </div>
      </div>
    </div>
  );
}
