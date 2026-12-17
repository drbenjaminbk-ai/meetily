export type Speaker = 'mic' | 'system';

interface WithSpeaker {
  speaker?: string | null;
}

/**
 * Roles make sense only when the other side was heard through the system audio.
 * In a face-to-face meeting the microphone hears everyone, so "Я" would be wrong there.
 */
export function hasSpeakerRoles(items: WithSpeaker[]): boolean {
  return items.some((item) => item.speaker === 'system');
}

export function speakerLabel(speaker?: string | null): string | null {
  if (speaker === 'mic') return 'Я';
  if (speaker === 'system') return 'Собеседники';
  return null;
}

/** "Я: " / "Собеседники: " for copied text and the summary, or an empty string */
export function speakerPrefix(item: WithSpeaker, showRoles: boolean): string {
  const label = showRoles ? speakerLabel(item.speaker) : null;
  return label ? `${label}: ` : '';
}
