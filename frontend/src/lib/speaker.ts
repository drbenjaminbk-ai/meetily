/**
 * 'mic' and 'system' come from the live recording. After the meeting the voices are
 * separated and become 'system-1', 'system-2', 'mix-1' and so on.
 */
interface WithSpeaker {
  speaker?: string | null;
}

/** Names given by the user, by speaker id */
export type SpeakerNames = Record<string, string>;

const SEPARATED = /^(?:mic|system|mix)-(\d+)$/;

export function isSeparatedSpeaker(speaker?: string | null): boolean {
  return !!speaker && SEPARATED.test(speaker);
}

/**
 * Roles make sense only when the other side was heard through the system audio.
 * In a face-to-face meeting the microphone hears everyone, so "Я" would be wrong there.
 */
export function hasSpeakerRoles(items: WithSpeaker[]): boolean {
  return items.some((item) => item.speaker === 'system' || isSeparatedSpeaker(item.speaker));
}

export function speakerLabel(speaker?: string | null, names: SpeakerNames = {}): string | null {
  if (!speaker) return null;
  if (names[speaker]) return names[speaker];
  if (speaker === 'mic') return 'Я';
  if (speaker === 'system') return 'Собеседники';
  const number = SEPARATED.exec(speaker)?.[1];
  return number ? `Спикер ${number}` : null;
}

/** "Я: " / "Анна: " for copied text and the summary, or an empty string */
export function speakerPrefix(item: WithSpeaker, showRoles: boolean, names: SpeakerNames = {}): string {
  const label = showRoles ? speakerLabel(item.speaker, names) : null;
  return label ? `${label}: ` : '';
}

const OTHER_COLORS = [
  'text-emerald-700',
  'text-orange-700',
  'text-purple-700',
  'text-rose-700',
  'text-teal-700',
  'text-amber-700',
  'text-fuchsia-700',
  'text-lime-700',
];

export function speakerColor(speaker?: string | null): string {
  if (speaker === 'mic') return 'text-blue-600';
  const number = Number(SEPARATED.exec(speaker ?? '')?.[1] ?? 1);
  return OTHER_COLORS[(number - 1) % OTHER_COLORS.length];
}
