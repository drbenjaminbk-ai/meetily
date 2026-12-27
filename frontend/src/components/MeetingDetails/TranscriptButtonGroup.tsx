"use client";

import { useState, useCallback } from 'react';
import { Button } from '@/components/ui/button';
import { ButtonGroup } from '@/components/ui/button-group';
import { Copy, FolderOpen, RefreshCw, Users } from 'lucide-react';
import Analytics from '@/lib/analytics';
import { RetranscribeDialog } from './RetranscribeDialog';
import { SeparateVoicesDialog } from './SpeakerDialogs';
import { useConfig } from '@/contexts/ConfigContext';


interface TranscriptButtonGroupProps {
  transcriptCount: number;
  onCopyTranscript: () => void;
  onOpenMeetingFolder: () => Promise<void>;
  meetingId?: string;
  meetingFolderPath?: string | null;
  onRefetchTranscripts?: () => Promise<void>;
  canSeparateVoices?: boolean;
  separatedCount?: number;
  onSeparateVoices?: (count: number | null) => Promise<void>;
}


export function TranscriptButtonGroup({
  transcriptCount,
  onCopyTranscript,
  onOpenMeetingFolder,
  meetingId,
  meetingFolderPath,
  onRefetchTranscripts,
  canSeparateVoices = false,
  separatedCount = 0,
  onSeparateVoices,
}: TranscriptButtonGroupProps) {
  const { betaFeatures } = useConfig();
  const [showRetranscribeDialog, setShowRetranscribeDialog] = useState(false);
  const [showVoicesDialog, setShowVoicesDialog] = useState(false);

  const handleRetranscribeComplete = useCallback(async () => {
    // Refetch transcripts to show the updated data
    if (onRefetchTranscripts) {
      await onRefetchTranscripts();
    }
    // The new phrases may again mix several voices
    if (canSeparateVoices) {
      await onSeparateVoices?.(separatedCount || null);
    }
  }, [onRefetchTranscripts, canSeparateVoices, separatedCount, onSeparateVoices]);

  return (
    <div className="flex items-center justify-center w-full gap-2">
      <ButtonGroup>
        <Button
          variant="outline"
          size="sm"
          className="px-2 @[28rem]:px-3"
          onClick={() => {
            Analytics.trackButtonClick('copy_transcript', 'meeting_details');
            onCopyTranscript();
          }}
          disabled={transcriptCount === 0}
          title={transcriptCount === 0 ? 'Расшифровки нет' : 'Скопировать расшифровку'}
        >
          <Copy />
          <span className="hidden @[28rem]:inline">Копировать</span>
        </Button>

        <Button
          size="sm"
          variant="outline"
          className="px-2 @[28rem]:px-4"
          onClick={() => {
            Analytics.trackButtonClick('open_recording_folder', 'meeting_details');
            onOpenMeetingFolder();
          }}
          title="Открыть папку с записью"
        >
          <FolderOpen className="@[28rem]:mr-2" size={18} />
          <span className="hidden @[28rem]:inline">Запись</span>
        </Button>

        {betaFeatures.importAndRetranscribe && meetingId && meetingFolderPath && (
          <Button
            size="sm"
            variant="outline"
            className="bg-gradient-to-r from-blue-50 to-purple-50 hover:from-blue-100 hover:to-purple-100 border-blue-200 px-2 @[28rem]:px-4"
            onClick={() => {
              Analytics.trackButtonClick('enhance_transcript', 'meeting_details');
              setShowRetranscribeDialog(true);
            }}
            title="Распознать запись заново"
          >
            <RefreshCw className="@[28rem]:mr-2" size={18} />
            <span className="hidden @[28rem]:inline">Заново</span>
          </Button>
        )}

        {canSeparateVoices && meetingFolderPath && transcriptCount > 0 && (
          <Button
            size="sm"
            variant="outline"
            className="px-2 @[28rem]:px-4"
            onClick={() => setShowVoicesDialog(true)}
            title="Разделить по голосам"
          >
            <Users className="@[28rem]:mr-2" size={18} />
            <span className="hidden @[28rem]:inline">Голоса</span>
          </Button>
        )}
      </ButtonGroup>

      <SeparateVoicesDialog
        open={showVoicesDialog}
        onOpenChange={setShowVoicesDialog}
        onStart={(count) => void onSeparateVoices?.(count)}
      />

      {betaFeatures.importAndRetranscribe && meetingId && meetingFolderPath && (
        <RetranscribeDialog
          open={showRetranscribeDialog}
          onOpenChange={setShowRetranscribeDialog}
          meetingId={meetingId}
          meetingFolderPath={meetingFolderPath}
          onComplete={handleRetranscribeComplete}
        />
      )}
    </div>
  );
}
