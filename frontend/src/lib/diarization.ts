import { invoke } from '@tauri-apps/api/core';
import type { SpeakerNames } from './speaker';

export interface MeetingSpeaker {
  id: string;
  name: string | null;
  seconds: number;
}

export interface DiarizationProgress {
  meeting_id: string;
  progress_percentage: number;
  message: string;
}

export function getMeetingSpeakers(meetingId: string): Promise<MeetingSpeaker[]> {
  return invoke<MeetingSpeaker[]>('get_meeting_speakers', { meetingId });
}

export function namesOf(speakers: MeetingSpeaker[]): SpeakerNames {
  return Object.fromEntries(speakers.flatMap((s) => (s.name ? [[s.id, s.name]] : [])));
}

/** Names for copied text and the summary. Without them the text is still useful. */
export async function loadSpeakerNames(meetingId: string): Promise<SpeakerNames> {
  try {
    return namesOf(await getMeetingSpeakers(meetingId));
  } catch (error) {
    console.error('Failed to load speaker names:', error);
    return {};
  }
}

export function startDiarization(meetingId: string, speakers: number | null): Promise<void> {
  return invoke('start_diarization', { meetingId, speakers });
}

/** Separate the voices of a new meeting, if the models are installed. Never fails. */
export async function startDiarizationForNewMeeting(meetingId: string): Promise<void> {
  try {
    if (await invoke<boolean>('diarization_available')) {
      await startDiarization(meetingId, null);
    }
  } catch (error) {
    console.warn('Speaker separation did not start:', error);
  }
}
