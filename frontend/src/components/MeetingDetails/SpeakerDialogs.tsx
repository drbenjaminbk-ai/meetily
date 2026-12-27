"use client";

import { FormEvent, useEffect, useState } from 'react';
import { toast } from 'sonner';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { MeetingSpeaker } from '@/lib/diarization';
import { isSeparatedSpeaker, SpeakerNames, speakerLabel } from '@/lib/speaker';

const AUTO = 'auto';
const NOBODY = 'nobody';
const MAX_SPEAKERS = 12;

interface EditSpeakerDialogProps {
  /** Speaker id, or null when the dialog is closed */
  speaker: string | null;
  speakers: MeetingSpeaker[];
  names: SpeakerNames;
  onClose: () => void;
  onRename: (speaker: string, name: string) => Promise<void>;
  onMerge: (from: string, into: string) => Promise<void>;
}

/** Name a speaker, or join it with another one that is the same person */
export function EditSpeakerDialog({
  speaker,
  speakers,
  names,
  onClose,
  onRename,
  onMerge,
}: EditSpeakerDialogProps) {
  const [name, setName] = useState('');
  const [mergeInto, setMergeInto] = useState(NOBODY);
  const [isSaving, setIsSaving] = useState(false);

  useEffect(() => {
    setName(speaker ? names[speaker] ?? '' : '');
    setMergeInto(NOBODY);
    // Only when another speaker is opened: typing must survive a reload of the names.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [speaker]);

  const others = isSeparatedSpeaker(speaker)
    ? speakers.filter((s) => s.id !== speaker && isSeparatedSpeaker(s.id))
    : [];

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (!speaker) return;
    setIsSaving(true);
    try {
      if (mergeInto !== NOBODY) {
        await onMerge(speaker, mergeInto);
      } else {
        await onRename(speaker, name.trim());
      }
      onClose();
    } catch (error) {
      toast.error('Не удалось сохранить', { description: String(error) });
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <Dialog open={speaker !== null} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-[400px]">
        <form onSubmit={handleSubmit}>
          <DialogHeader>
            <DialogTitle>{speakerLabel(speaker, names)}</DialogTitle>
            <DialogDescription>Имя поменяется во всей встрече</DialogDescription>
          </DialogHeader>
          <div className="space-y-4 py-4">
            <Input
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={speakerLabel(speaker) ?? ''}
              aria-label="Имя"
              maxLength={60}
              disabled={mergeInto !== NOBODY}
            />
            {others.length > 0 && (
              <div className="space-y-2">
                <p className="text-sm font-medium">Это тот же человек, что и</p>
                <Select value={mergeInto} onValueChange={setMergeInto}>
                  <SelectTrigger className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NOBODY}>Никто, это отдельный человек</SelectItem>
                    {others.map((other) => (
                      <SelectItem key={other.id} value={other.id}>
                        {speakerLabel(other.id, names)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>Отмена</Button>
            <Button type="submit" className="bg-blue-600 hover:bg-blue-700" disabled={isSaving}>
              {mergeInto !== NOBODY ? 'Объединить' : 'Сохранить'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

interface SeparateVoicesDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onStart: (count: number | null) => void;
}

/** Separate the voices again, with a known number of people if the guess was wrong */
export function SeparateVoicesDialog({ open, onOpenChange, onStart }: SeparateVoicesDialogProps) {
  const [count, setCount] = useState(AUTO);

  useEffect(() => {
    if (open) setCount(AUTO);
  }, [open]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-[400px]">
        <DialogHeader>
          <DialogTitle>Разделить по голосам</DialogTitle>
          <DialogDescription>
            Если вы записывали созвон, себя не считайте: ваш голос записан отдельно.
            В загруженном файле считайте всех.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-2 py-4">
          <p className="text-sm font-medium">Сколько человек говорило</p>
          <Select value={count} onValueChange={setCount}>
            <SelectTrigger className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent className="max-h-60">
              <SelectItem value={AUTO}>Определить автоматически</SelectItem>
              {Array.from({ length: MAX_SPEAKERS }, (_, i) => String(i + 1)).map((n) => (
                <SelectItem key={n} value={n}>{n}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>Отмена</Button>
          <Button
            className="bg-blue-600 hover:bg-blue-700"
            onClick={() => {
              onOpenChange(false);
              onStart(count === AUTO ? null : Number(count));
            }}
          >
            Разделить
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
