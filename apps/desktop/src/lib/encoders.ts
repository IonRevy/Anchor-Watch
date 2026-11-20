// The H.264 encoders the Studio's program can use (host.rs list_encoders): Automatic, one
// graphics card's hardware encoder, or Windows' software encoder on the processor.
//
// In a plain browser (`npm run dev`) the list is this PC's: the NVIDIA encoder and
// software.
import { invoke, isTauri } from '@tauri-apps/api/core';

export type EncoderChoice =
  | { kind: 'automatic' }
  /** One card's encoder: the card's LUID (hex, changes when the PC restarts) and the encoder's name. */
  | { kind: 'hardware'; adapter: string; name: string }
  | { kind: 'software' };

export type EncoderVendor = 'nvidia' | 'amd' | 'intel' | 'software' | 'other';

export interface EncoderOption {
  choice: EncoderChoice;
  /** The encoder's own name ("NVIDIA H.264 Encoder MFT"), or "Automatic". */
  name: string;
  /** The graphics card it runs on (for Automatic, the one it uses now); empty for software. */
  card: string;
  vendor: EncoderVendor;
  hardware: boolean;
}

/** A stable key for a choice, for a select's values. */
export function choiceKey(choice: EncoderChoice): string {
  return choice.kind === 'hardware' ? `hardware:${choice.adapter}:${choice.name}` : choice.kind;
}

/** How an option reads in a list. */
export function optionLabel(option: EncoderOption): string {
  if (option.choice.kind === 'automatic') {
    return option.hardware ? `Automatic (${option.card})` : 'Automatic (software)';
  }
  if (option.choice.kind === 'software') return 'Software, on the processor';
  return `${option.name} · ${option.card}`;
}

export async function listEncoders(): Promise<EncoderOption[]> {
  if (!isTauri()) return mockOptions();
  return invoke<EncoderOption[]>('list_encoders');
}

// ---------------------------------------------------------------------------------
// Browser mocks

function mockOptions(): EncoderOption[] {
  const card = 'NVIDIA GeForce RTX 2070';
  const nvidia: EncoderChoice = { kind: 'hardware', adapter: '000000000000bf08', name: 'NVIDIA H.264 Encoder MFT' };
  return [
    { choice: { kind: 'automatic' }, name: 'Automatic', card, vendor: 'nvidia', hardware: true },
    { choice: nvidia, name: nvidia.name, card, vendor: 'nvidia', hardware: true },
    { choice: { kind: 'software' }, name: 'Software (Microsoft H.264 encoder, on the processor)', card: '', vendor: 'software', hardware: false },
  ];
}
