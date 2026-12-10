import { invoke } from '@tauri-apps/api/core';
import type { BatchSummary, FileTransaction, ModelInfo } from '../types';

/** Tauri rejects commands with a plain string (our Rust `Result<_, String>`) or an Error. */
export const errorMessage = (error: unknown): string => {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  try {
    return JSON.stringify(error);
  } catch {
    return String(error);
  }
};

export const getTransactions = async (): Promise<FileTransaction[]> => {
  try {
    return await invoke<FileTransaction[]>('get_transactions');
  } catch (error) {
    console.error('Failed to fetch transactions:', error);
    return [];
  }
};

/** Returns null when the backend could not be queried at all. */
export const getModelInfo = async (): Promise<ModelInfo | null> => {
  try {
    return await invoke<ModelInfo>('get_model_info');
  } catch (error) {
    console.error('Failed to fetch model info:', error);
    return null;
  }
};

export const setWatchDirectory = async (path: string): Promise<string> => {
  return await invoke<string>('set_watch_directory', { path });
};

export const undoTransaction = async (id: string): Promise<FileTransaction> => {
  return await invoke<FileTransaction>('undo_transaction', { id });
};

export const runBatchProcessing = async (): Promise<BatchSummary> => {
  return await invoke<BatchSummary>('run_batch_processing');
};

export const openExternalUrl = async (url: string): Promise<void> => {
  try {
    await invoke('launch_external_url', { url });
  } catch (error) {
    console.error('Failed to open external URL via Tauri command:', error);
    window.open(url, '_blank', 'noopener,noreferrer');
  }
};
