import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import {
  DiarizationProgress,
  getMeetingSpeakers,
  MeetingSpeaker,
  namesOf,
  startDiarization,
} from '@/lib/diarization';
import { isSeparatedSpeaker } from '@/lib/speaker';

/** Speakers of the opened meeting: the running separation, names and corrections. */
export function useMeetingSpeakers(meetingId?: string, onTranscriptsChanged?: () => Promise<void>) {
  const [available, setAvailable] = useState(false);
  const [speakers, setSpeakers] = useState<MeetingSpeaker[]>([]);
  const [progress, setProgress] = useState<DiarizationProgress | null>(null);

  const onChangedRef = useRef(onTranscriptsChanged);
  useEffect(() => { onChangedRef.current = onTranscriptsChanged; }, [onTranscriptsChanged]);
  const meetingIdRef = useRef(meetingId);
  meetingIdRef.current = meetingId;

  const reload = useCallback(async () => {
    if (!meetingId) return;
    try {
      const loaded = await getMeetingSpeakers(meetingId);
      if (meetingIdRef.current === meetingId) setSpeakers(loaded);
    } catch (error) {
      console.error('Failed to load speakers:', error);
    }
  }, [meetingId]);

  useEffect(() => {
    setSpeakers([]);
    setProgress(null);
    if (!meetingId) return;

    let active = true;
    const unlisteners: (() => void)[] = [];
    const subscribe = async <T extends { meeting_id: string }>(event: string, handler: (payload: T) => void) => {
      const unlisten = await listen<T>(event, ({ payload }) => {
        if (active && payload.meeting_id === meetingId) handler(payload);
      });
      if (active) unlisteners.push(unlisten);
      else unlisten();
    };

    const setup = async () => {
      await subscribe<DiarizationProgress>('diarization-progress', setProgress);
      await subscribe('diarization-complete', async () => {
        setProgress(null);
        await reload();
        await onChangedRef.current?.();
      });
      await subscribe<{ meeting_id: string; error: string }>('diarization-error', ({ error }) => {
        setProgress(null);
        toast.error('Не удалось разделить голоса', { description: error });
      });
      const isAvailable = await invoke<boolean>('diarization_available');
      const running = await invoke<DiarizationProgress | null>('diarization_status');
      if (!active) return;
      setAvailable(isAvailable);
      if (running?.meeting_id === meetingId) setProgress(running);
      await reload();
    };
    setup().catch((error) => console.error('Failed to set up speakers:', error));

    return () => {
      active = false;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [meetingId, reload]);

  const separate = useCallback(async (count: number | null) => {
    if (!meetingId) return;
    setProgress({ meeting_id: meetingId, progress_percentage: 0, message: 'Читаю запись...' });
    try {
      await startDiarization(meetingId, count);
    } catch (error) {
      setProgress(null);
      toast.error('Не удалось разделить голоса', { description: String(error) });
    }
  }, [meetingId]);

  const rename = useCallback(async (speaker: string, name: string) => {
    await invoke('rename_meeting_speaker', { meetingId, speaker, name });
    await reload();
  }, [meetingId, reload]);

  const merge = useCallback(async (from: string, into: string) => {
    await invoke('merge_meeting_speakers', { meetingId, from, into });
    await reload();
    await onChangedRef.current?.();
  }, [meetingId, reload]);

  const names = useMemo(() => namesOf(speakers), [speakers]);
  const separatedCount = speakers.filter((s) => isSeparatedSpeaker(s.id)).length;

  return { available, speakers, names, separatedCount, progress, reload, separate, rename, merge };
}
