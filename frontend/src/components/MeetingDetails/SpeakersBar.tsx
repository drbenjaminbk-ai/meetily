"use client";

import { Loader2 } from 'lucide-react';
import { DiarizationProgress, MeetingSpeaker } from '@/lib/diarization';
import { SpeakerNames, speakerColor, speakerLabel } from '@/lib/speaker';

interface SpeakersBarProps {
  speakers: MeetingSpeaker[];
  names: SpeakerNames;
  progress: DiarizationProgress | null;
  onSpeakerClick: (speaker: string) => void;
}

/** Everyone in the meeting, or the progress while the voices are being separated */
export function SpeakersBar({ speakers, names, progress, onSpeakerClick }: SpeakersBarProps) {
  if (progress) {
    return (
      <div className="flex items-center justify-center gap-2 pt-3 text-sm text-gray-600" role="status">
        <Loader2 className="h-4 w-4 animate-spin text-blue-600" />
        <span>{progress.message} {progress.progress_percentage}%</span>
      </div>
    );
  }
  if (speakers.length === 0) return null;

  return (
    <div className="flex flex-wrap justify-center gap-1.5 pt-3">
      {speakers.map((speaker) => (
        <button
          key={speaker.id}
          type="button"
          onClick={() => onSpeakerClick(speaker.id)}
          title="Назвать или объединить"
          className="rounded-full border border-gray-200 px-2.5 py-0.5 text-xs hover:bg-gray-50"
        >
          <span className={`font-medium ${speakerColor(speaker.id)}`}>{speakerLabel(speaker.id, names)}</span>
          <span className="ml-1 text-gray-400">{Math.max(1, Math.round(speaker.seconds / 60))} мин</span>
        </button>
      ))}
    </div>
  );
}
