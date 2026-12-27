//! Separates the voices of a finished meeting into "Speaker 1", "Speaker 2" and so on.
//!
//! Everything runs on this computer. The two models are installed by hand into
//! `models/diarization`; without them the meeting keeps its plain roles.

use super::common::{unload_engine_after_batch, write_transcripts_json};
use super::decoder::decode_audio_file;
use super::echo_filter::{SPEAKER_MIC, SPEAKER_SYSTEM};
use super::incremental_saver::track_file_name;
use super::recording_saver::{TRACK_MICROPHONE, TRACK_SYSTEM};
use super::retranscription::{find_audio_file, get_or_init_parakeet, is_retranscription_in_progress};
use super::speaker_clustering::{
    class_to_voices, find_pieces, find_turns, match_speakers, normalize, separated_track,
    speaker_id, split_phrase, window_starts, Fbank, LabeledPhrase, Turn, MEL_BINS, SAMPLE_RATE,
    WINDOW,
};
use crate::api::TranscriptSegment;
use crate::state::AppState;
use anyhow::{anyhow, Result};
use log::{info, warn};
use ndarray::Array3;
use ort::{inputs, session::Session, value::TensorRef};
use serde::Serialize;
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use uuid::Uuid;

const SEGMENTATION_MODEL: &str = "speaker-segmentation.onnx";
const EMBEDDING_MODEL: &str = "speaker-embedding.onnx";
/// Speakers of a recording that has no separate role tracks.
const TRACK_MIXED: &str = "mix";
/// Shorter sounds than this say little about the voice, so take some audio around them.
const MIN_PRINT_SAMPLES: usize = SAMPLE_RATE / 2;

/// Meeting that is being processed, with the last progress update.
static CURRENT: Mutex<Option<DiarizationProgress>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize)]
pub struct DiarizationProgress {
    pub meeting_id: String,
    pub progress_percentage: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MeetingSpeaker {
    pub id: String,
    pub name: Option<String>,
    pub seconds: f64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Phrase {
    id: String,
    transcript: String,
    timestamp: String,
    audio_start_time: Option<f64>,
    audio_end_time: Option<f64>,
    speaker: Option<String>,
}

impl Phrase {
    fn range(&self) -> Option<(f64, f64)> {
        let start = self.audio_start_time?;
        Some((start, self.audio_end_time.unwrap_or(start).max(start)))
    }

    fn track(&self) -> Option<&str> {
        let speaker = self.speaker.as_deref()?;
        Some(separated_track(speaker).unwrap_or(speaker))
    }

    fn labeled(&self) -> Option<LabeledPhrase> {
        let speaker = self.speaker.clone()?;
        separated_track(&speaker)?;
        let (start, end) = self.range()?;
        Some(LabeledPhrase { start, end, speaker })
    }
}

struct RunningGuard;

impl RunningGuard {
    fn acquire(meeting_id: &str) -> Result<Self, String> {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if current.is_some() {
            return Err("Уже разделяю голоса в другой встрече, подождите".to_string());
        }
        *current = Some(DiarizationProgress {
            meeting_id: meeting_id.to_string(),
            progress_percentage: 0,
            message: "Читаю запись...".to_string(),
        });
        Ok(Self)
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

pub fn is_diarization_in_progress() -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

fn emit_progress<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, percentage: u32, message: &str) {
    let progress = DiarizationProgress {
        meeting_id: meeting_id.to_string(),
        progress_percentage: percentage,
        message: message.to_string(),
    };
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(progress.clone());
    let _ = app.emit("diarization-progress", progress);
}

fn models_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf> {
    Ok(app.path().app_data_dir()?.join("models").join("diarization"))
}

fn models_ready<R: Runtime>(app: &AppHandle<R>) -> bool {
    models_dir(app).is_ok_and(|dir| {
        dir.join(SEGMENTATION_MODEL).is_file() && dir.join(EMBEDDING_MODEL).is_file()
    })
}

fn open_model(path: &Path, threads: usize) -> Result<Session> {
    crate::ensure_onnx_runtime_available()?;
    Ok(Session::builder()?.with_intra_threads(threads)?.commit_from_file(path)?)
}

/// Voices heard in every frame of every window.
fn segment(
    session: &mut Session,
    samples: &[f32],
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Vec<u8>>> {
    let starts = window_starts(samples.len());
    let mut windows = Vec::with_capacity(starts.len());
    for (i, &start) in starts.iter().enumerate() {
        let mut window = samples[start.min(samples.len())..(start + WINDOW).min(samples.len())].to_vec();
        window.resize(WINDOW, 0.0);
        let input = Array3::from_shape_vec((1, 1, WINDOW), window)?;
        let outputs = session.run(inputs!["x" => TensorRef::from_array_view(input.view())?])?;
        let scores = outputs
            .get("y")
            .ok_or_else(|| anyhow!("Segmentation model has no output"))?
            .try_extract_array::<f32>()?;
        let voices = scores
            .rows()
            .into_iter()
            .map(|row| {
                let best = row
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map_or(0, |(class, _)| class);
                class_to_voices(best)
            })
            .collect();
        windows.push(voices);
        progress(i + 1, starts.len());
    }
    Ok(windows)
}

fn voice_print(session: &mut Session, fbank: &Fbank, samples: &[f32]) -> Result<Vec<f32>> {
    let features = fbank.compute(samples);
    let frames = features.len() / MEL_BINS;
    let input = Array3::from_shape_vec((1, frames, MEL_BINS), features)?;
    let outputs = session.run(inputs!["x" => TensorRef::from_array_view(input.view())?])?;
    let print = outputs
        .get("embedding")
        .ok_or_else(|| anyhow!("Voice print model has no output"))?
        .try_extract_array::<f32>()?;
    let mut print: Vec<f32> = print.iter().copied().collect();
    normalize(&mut print);
    Ok(print)
}

/// Listen to the recording and find who speaks when.
fn listen(
    models: &Path,
    samples: &[f32],
    threads: usize,
    expected: Option<usize>,
    progress: impl Fn(u32),
) -> Result<Vec<Turn>> {
    let windows = {
        let mut session = open_model(&models.join(SEGMENTATION_MODEL), threads)?;
        segment(&mut session, samples, |done, all| progress(5 + (15 * done / all) as u32))?
    };
    let pieces = find_pieces(samples.len(), &windows);
    let mut session = open_model(&models.join(EMBEDDING_MODEL), threads)?;
    let fbank = Fbank::new();
    let mut prints = Vec::with_capacity(pieces.len());
    for (i, piece) in pieces.iter().enumerate() {
        let (mut start, mut end) = (piece.start, piece.end);
        if end - start < MIN_PRINT_SAMPLES {
            let middle = (start + end) / 2;
            start = middle.saturating_sub(MIN_PRINT_SAMPLES / 2);
            end = middle + MIN_PRINT_SAMPLES / 2;
        }
        prints.push(voice_print(&mut session, &fbank, &samples[start..end.min(samples.len())])?);
        if i % 10 == 0 {
            progress(20 + (55 * i / pieces.len()) as u32);
        }
    }
    Ok(find_turns(&pieces, &prints, expected))
}

/// The audio to listen to and the track name of its speakers.
/// When the other side was heard through the system audio, "me" is already known.
fn choose_track(folder: &Path, phrases: &[Phrase]) -> Result<(PathBuf, &'static str)> {
    let has = |track: Option<&str>| phrases.iter().any(|phrase| phrase.track() == track);
    let microphone = folder.join(track_file_name(TRACK_MICROPHONE));
    let system = folder.join(track_file_name(TRACK_SYSTEM));
    if has(None) || has(Some(TRACK_MIXED)) {
        Ok((find_audio_file(folder)?, TRACK_MIXED))
    } else if has(Some(SPEAKER_SYSTEM)) {
        let audio = if system.is_file() { system } else { find_audio_file(folder)? };
        Ok((audio, SPEAKER_SYSTEM))
    } else {
        // A face-to-face meeting: the microphone heard everyone.
        let audio = if microphone.is_file() { microphone } else { find_audio_file(folder)? };
        Ok((audio, SPEAKER_MIC))
    }
}

async fn load_phrases(pool: &SqlitePool, meeting_id: &str) -> Result<Vec<Phrase>> {
    Ok(sqlx::query_as::<_, Phrase>(
        "SELECT id, transcript, timestamp, audio_start_time, audio_end_time, speaker
         FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time ASC",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await?)
}

/// A phrase after the separation: the same text, or several texts by different people.
struct Relabeled {
    old: Phrase,
    parts: Vec<(f64, f64, String, Option<String>)>, // start, end, speaker, new text
}

async fn run<R: Runtime>(
    app: &AppHandle<R>,
    meeting_id: &str,
    expected: Option<usize>,
) -> Result<usize> {
    let pool = app
        .try_state::<AppState>()
        .ok_or_else(|| anyhow!("App state not available"))?
        .db_manager
        .pool()
        .clone();
    let folder: Option<String> =
        sqlx::query_scalar("SELECT folder_path FROM meetings WHERE id = ?")
            .bind(meeting_id)
            .fetch_one(&pool)
            .await?;
    let folder = PathBuf::from(folder.ok_or_else(|| anyhow!("У встречи нет папки с записью"))?);
    let phrases = load_phrases(&pool, meeting_id).await?;
    if phrases.is_empty() {
        return Ok(0);
    }
    let (audio, track) = choose_track(&folder, &phrases)?;
    info!("Separating voices of meeting {} in {}", meeting_id, audio.display());

    emit_progress(app, meeting_id, 1, "Читаю запись...");
    let models = models_dir(app)?;
    // Leave the processor to the next call if it is already being recorded.
    let recording = crate::audio::recording_commands::is_recording().await;
    let threads = if recording { 2 } else { 4 };
    let (progress_app, progress_meeting) = (app.clone(), meeting_id.to_string());
    let (samples, turns) = tokio::task::spawn_blocking(move || -> Result<_> {
        let samples = decode_audio_file(&audio)?.to_whisper_format();
        let turns = listen(&models, &samples, threads, expected, |percentage| {
            emit_progress(&progress_app, &progress_meeting, percentage, "Сравниваю голоса...");
        })?;
        Ok((samples, turns))
    })
    .await
    .map_err(|e| anyhow!("Voice separation task failed: {}", e))??;
    if turns.is_empty() {
        return Err(anyhow!("В записи не найдена речь"));
    }

    let mut changes: Vec<Relabeled> = phrases
        .iter()
        .filter(|phrase| match phrase.track() {
            None => track == TRACK_MIXED,
            Some(own) => own == track,
        })
        .filter_map(|phrase| {
            let (start, end) = phrase.range()?;
            let parts = split_phrase(start, end, &turns)
                .into_iter()
                .map(|part| (part.start, part.end, speaker_id(track, part.speaker), None))
                .collect();
            Some(Relabeled { old: phrase.clone(), parts })
        })
        .collect();
    recognize_parts(app, meeting_id, &samples, &mut changes).await;

    emit_progress(app, meeting_id, 98, "Сохраняю...");
    save(&pool, meeting_id, &phrases, &changes).await?;
    if let Err(e) = write_meeting_transcripts(&pool, meeting_id, &folder).await {
        warn!("Failed to write transcripts.json: {}", e);
    }

    let mut speakers: Vec<&String> =
        changes.iter().flat_map(|change| change.parts.iter().map(|part| &part.2)).collect();
    speakers.sort();
    speakers.dedup();
    info!("Meeting {} has {} separate voices", meeting_id, speakers.len());
    Ok(speakers.len())
}

/// Phrases shared by several people are recognized again, part by part, because the text
/// has no word times. If that fails, the phrase stays whole and goes to the main speaker.
async fn recognize_parts<R: Runtime>(
    app: &AppHandle<R>,
    meeting_id: &str,
    samples: &[f32],
    changes: &mut [Relabeled],
) {
    let total = changes.iter().filter(|change| change.parts.len() > 1).count();
    if total == 0 {
        return;
    }
    emit_progress(app, meeting_id, 75, "Делю общие фразы...");
    let engine = match get_or_init_parakeet(app, None).await {
        Ok(engine) => Some(engine),
        Err(e) => {
            warn!("Phrases with several voices stay whole: {}", e);
            None
        }
    };
    let mut done = 0;
    for change in changes.iter_mut().filter(|change| change.parts.len() > 1) {
        let mut parts = Vec::new();
        if let Some(engine) = &engine {
            for (start, end, speaker, _) in &change.parts {
                let from = ((start * SAMPLE_RATE as f64) as usize).min(samples.len());
                let to = ((end * SAMPLE_RATE as f64) as usize).clamp(from, samples.len());
                match engine.transcribe_audio(samples[from..to].to_vec()).await {
                    Ok(text) if !text.trim().is_empty() => {
                        parts.push((*start, *end, speaker.clone(), Some(text.trim().to_string())));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        warn!("Failed to recognize a part of a phrase: {}", e);
                        parts.clear();
                        break;
                    }
                }
            }
        }
        if parts.len() < 2 {
            let main = change
                .parts
                .iter()
                .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
                .map(|part| part.2.clone())
                .unwrap_or_default();
            let (start, end) = change.old.range().unwrap_or_default();
            parts = vec![(start, end, main, None)];
        }
        change.parts = parts;
        done += 1;
        emit_progress(app, meeting_id, 75 + (22 * done / total) as u32, "Делю общие фразы...");
    }
    if engine.is_some() {
        unload_engine_after_batch(true).await;
    }
}

async fn save(
    pool: &SqlitePool,
    meeting_id: &str,
    phrases: &[Phrase],
    changes: &[Relabeled],
) -> Result<()> {
    let old: Vec<LabeledPhrase> = phrases.iter().filter_map(Phrase::labeled).collect();
    let new: Vec<LabeledPhrase> = changes
        .iter()
        .flat_map(|change| &change.parts)
        .map(|(start, end, speaker, _)| LabeledPhrase {
            start: *start,
            end: *end,
            speaker: speaker.clone(),
        })
        .collect();
    let matched = match_speakers(&old, &new);

    let mut tx = pool.begin().await?;
    for Relabeled { old, parts } in changes {
        if let [(_, _, speaker, None)] = &parts[..] {
            sqlx::query("UPDATE transcripts SET speaker = ? WHERE id = ?")
                .bind(speaker)
                .bind(&old.id)
                .execute(&mut *tx)
                .await?;
            continue;
        }
        if parts.is_empty() {
            continue;
        }
        let deleted = sqlx::query("DELETE FROM transcripts WHERE id = ?")
            .bind(&old.id)
            .execute(&mut *tx)
            .await?;
        if deleted.rows_affected() == 0 {
            return Err(anyhow!("Расшифровка изменилась, попробуйте ещё раз"));
        }
        for (start, end, speaker, text) in parts {
            sqlx::query(
                "INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration, speaker)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(format!("transcript-{}", Uuid::new_v4()))
            .bind(meeting_id)
            .bind(text.as_deref().unwrap_or(&old.transcript))
            .bind(&old.timestamp)
            .bind(start)
            .bind(end)
            .bind(end - start)
            .bind(speaker)
            .execute(&mut *tx)
            .await?;
        }
    }

    // The numbers may have changed, the names stay with the voices.
    let names = load_names(&mut tx, meeting_id).await?;
    for speaker in names.keys().filter(|speaker| separated_track(speaker).is_some()) {
        sqlx::query("DELETE FROM speaker_names WHERE meeting_id = ? AND speaker = ?")
            .bind(meeting_id)
            .bind(speaker)
            .execute(&mut *tx)
            .await?;
    }
    for (speaker, name) in &names {
        if let Some(now) = matched.get(speaker) {
            save_name(&mut tx, meeting_id, now, name).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn load_names(
    conn: &mut sqlx::SqliteConnection,
    meeting_id: &str,
) -> Result<HashMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT speaker, name FROM speaker_names WHERE meeting_id = ?")
            .bind(meeting_id)
            .fetch_all(conn)
            .await?;
    Ok(rows.into_iter().collect())
}

async fn save_name(
    conn: &mut sqlx::SqliteConnection,
    meeting_id: &str,
    speaker: &str,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR REPLACE INTO speaker_names (meeting_id, speaker, name) VALUES (?, ?, ?)")
        .bind(meeting_id)
        .bind(speaker)
        .bind(name)
        .execute(conn)
        .await?;
    Ok(())
}

async fn write_meeting_transcripts(pool: &SqlitePool, meeting_id: &str, folder: &Path) -> Result<()> {
    let segments: Vec<TranscriptSegment> = load_phrases(pool, meeting_id)
        .await?
        .into_iter()
        .map(|phrase| TranscriptSegment {
            duration: phrase.range().map(|(start, end)| end - start),
            id: phrase.id,
            text: phrase.transcript,
            timestamp: phrase.timestamp,
            audio_start_time: phrase.audio_start_time,
            audio_end_time: phrase.audio_end_time,
            speaker: phrase.speaker,
        })
        .collect();
    write_transcripts_json(folder, &segments)
}

/// Are the voice models installed?
#[tauri::command]
pub async fn diarization_available<R: Runtime>(app: AppHandle<R>) -> bool {
    models_ready(&app)
}

/// The running separation, so a reopened page can show it.
#[tauri::command]
pub async fn diarization_status() -> Option<DiarizationProgress> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Separate the voices in the background. Results arrive as `diarization-complete`
/// or `diarization-error`.
#[tauri::command]
pub async fn start_diarization<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    speakers: Option<usize>,
) -> Result<(), String> {
    if !models_ready(&app) {
        return Err("Модели для разделения голосов не установлены".to_string());
    }
    if is_retranscription_in_progress() {
        return Err("Сначала дождитесь конца повторного распознавания".to_string());
    }
    let guard = RunningGuard::acquire(&meeting_id)?;
    tauri::async_runtime::spawn(async move {
        let result = run(&app, &meeting_id, speakers).await;
        drop(guard);
        let _ = match result {
            Ok(count) => app.emit(
                "diarization-complete",
                serde_json::json!({ "meeting_id": meeting_id, "speakers": count }),
            ),
            Err(e) => {
                warn!("Voice separation failed for meeting {}: {}", meeting_id, e);
                app.emit(
                    "diarization-error",
                    serde_json::json!({ "meeting_id": meeting_id, "error": e.to_string() }),
                )
            }
        };
    });
    Ok(())
}

/// Speakers of a meeting with their names, those who spoke most first.
#[tauri::command]
pub async fn get_meeting_speakers(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
) -> Result<Vec<MeetingSpeaker>, String> {
    let rows: Vec<(String, Option<String>, f64)> = sqlx::query_as(
        "SELECT t.speaker, n.name,
                CAST(COALESCE(SUM(t.audio_end_time - t.audio_start_time), 0) AS REAL) AS seconds
         FROM transcripts t
         LEFT JOIN speaker_names n ON n.meeting_id = t.meeting_id AND n.speaker = t.speaker
         WHERE t.meeting_id = ? AND t.speaker IS NOT NULL
         GROUP BY t.speaker, n.name
         ORDER BY seconds DESC",
    )
    .bind(&meeting_id)
    .fetch_all(state.db_manager.pool())
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.into_iter().map(|(id, name, seconds)| MeetingSpeaker { id, name, seconds }).collect())
}

/// Give a speaker a name, or remove it with an empty one.
#[tauri::command]
pub async fn rename_meeting_speaker(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
    speaker: String,
    name: String,
) -> Result<(), String> {
    let mut conn = state.db_manager.pool().acquire().await.map_err(|e| e.to_string())?;
    let name = name.trim();
    let result = if name.is_empty() {
        sqlx::query("DELETE FROM speaker_names WHERE meeting_id = ? AND speaker = ?")
            .bind(&meeting_id)
            .bind(&speaker)
            .execute(&mut *conn)
            .await
            .map(|_| ())
    } else {
        save_name(&mut conn, &meeting_id, &speaker, name).await
    };
    result.map_err(|e| e.to_string())
}

/// Two voices turned out to be one person: everything `from` said now belongs to `into`.
#[tauri::command]
pub async fn merge_meeting_speakers(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
    from: String,
    into: String,
) -> Result<(), String> {
    if is_diarization_in_progress() {
        return Err("Дождитесь конца разделения голосов".to_string());
    }
    if from == into || separated_track(&from).is_none() || separated_track(&from) != separated_track(&into) {
        return Err("Этих спикеров нельзя объединить".to_string());
    }
    merge(state.db_manager.pool(), &meeting_id, &from, &into).await.map_err(|e| e.to_string())
}

async fn merge(pool: &SqlitePool, meeting_id: &str, from: &str, into: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE transcripts SET speaker = ? WHERE meeting_id = ? AND speaker = ?")
        .bind(into)
        .bind(meeting_id)
        .bind(from)
        .execute(&mut *tx)
        .await?;
    let names = load_names(&mut tx, meeting_id).await?;
    if let (Some(name), None) = (names.get(from), names.get(into)) {
        save_name(&mut tx, meeting_id, into, name).await?;
    }
    sqlx::query("DELETE FROM speaker_names WHERE meeting_id = ? AND speaker = ?")
        .bind(meeting_id)
        .bind(from)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}
