//! Muxer fMP4 propio, sin ffmpeg.
//!
//! YouTube sirve vídeo y audio como dos fMP4 fragmentados independientes.
//! Aquí se combinan sus `moov` (declarando la pista de audio con ID 2) y se
//! intercalan los fragmentos por tiempo, en streaming y sin cargar el archivo
//! entero en memoria.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::media::allowed_media_host;

#[derive(Clone, Copy)]
pub struct BoxRef {
    pub start: usize,
    pub end: usize,
    pub header: usize,
    pub kind: [u8; 4],
}

impl BoxRef {
    fn is(&self, name: &str) -> bool {
        &self.kind[..] == name.as_bytes()
    }
}

fn read_u16(buf: &[u8], pos: usize) -> Option<u16> {
    let slice = buf.get(pos..pos + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32(buf: &[u8], pos: usize) -> Option<u32> {
    let slice = buf.get(pos..pos + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(buf: &[u8], pos: usize) -> Option<u64> {
    let slice = buf.get(pos..pos + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn write_u32(buf: &mut [u8], pos: usize, value: u32) {
    if pos + 4 <= buf.len() {
        buf[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
    }
}

pub fn boxes_range(buf: &[u8], start: usize, end: usize) -> Vec<BoxRef> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let mut size = read_u32(buf, pos).unwrap_or(0) as u64;
        let mut header = 8usize;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&buf[pos + 4..pos + 8]);
        if size == 1 {
            match read_u64(buf, pos + 8) {
                Some(value) => {
                    size = value;
                    header = 16;
                }
                None => break,
            }
        } else if size == 0 {
            size = (end - pos) as u64;
        }
        if size < header as u64 || pos as u64 + size > end as u64 {
            break;
        }
        out.push(BoxRef {
            start: pos,
            end: pos + size as usize,
            header,
            kind,
        });
        pos += size as usize;
    }
    out
}

pub fn boxes(buf: &[u8]) -> Vec<BoxRef> {
    boxes_range(buf, 0, buf.len())
}

fn child(buf: &[u8], start: usize, end: usize, name: &str) -> Option<BoxRef> {
    boxes_range(buf, start, end)
        .into_iter()
        .find(|item| item.is(name))
}

#[derive(Clone)]
pub struct SidxEntry {
    pub size: u64,
    pub duration: u64,
}

#[derive(Clone)]
pub struct Sidx {
    pub timescale: u64,
    pub first_time: u64,
    pub first_offset: u64,
    pub base: u64,
    pub entries: Vec<SidxEntry>,
}

pub fn parse_sidx(buf: &[u8]) -> Option<Sidx> {
    let sidx = boxes(buf).into_iter().find(|item| item.is("sidx"))?;
    let p = sidx.start + 8;
    let version = *buf.get(p)?;
    let timescale = read_u32(buf, p + 8)? as u64;
    if timescale == 0 || version > 1 {
        return None;
    }
    let mut q = p + 12;
    let (first_time, first_offset) = if version == 0 {
        let time = read_u32(buf, q)? as u64;
        let offset = read_u32(buf, q + 4)? as u64;
        q += 8;
        (time, offset)
    } else {
        let time = read_u64(buf, q)?;
        let offset = read_u64(buf, q + 8)?;
        q += 16;
        (time, offset)
    };
    let count = read_u16(buf, q + 2)? as usize;
    q += 4;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if q + 12 > buf.len() {
            break;
        }
        let size = (read_u32(buf, q)? & 0x7fff_ffff) as u64;
        let duration = read_u32(buf, q + 4)? as u64;
        entries.push(SidxEntry { size, duration });
        q += 12;
    }
    if entries.is_empty() {
        return None;
    }
    Some(Sidx {
        timescale,
        first_time,
        first_offset,
        base: sidx.end as u64,
        entries,
    })
}

pub struct InitInfo {
    pub init: Bytes,
    pub index: Option<Sidx>,
}

async fn fetch_range(
    client: &reqwest::Client,
    url: &str,
    start: u64,
    end: u64,
) -> Result<(Bytes, u64), String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("URL de medios inválida: {e}"))?;
    if parsed.scheme() != "https" || !allowed_media_host(parsed.host_str().unwrap_or("")) {
        return Err("Host de medios no permitido".to_string());
    }
    let response = client
        .get(parsed.as_str())
        .header(reqwest::header::USER_AGENT, crate::media::UA)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        .send()
        .await
        .map_err(|e| format!("No se pudo contactar con el servidor de medios: {e}"))?;
    let status = response.status();
    if !status.is_success() && status.as_u16() != 206 {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let total = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit('/').next())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Error leyendo el servidor de medios: {e}"))?;
    if bytes.is_empty() {
        return Err("Respuesta vacía del servidor de medios".to_string());
    }
    let total = if total == 0 { bytes.len() as u64 } else { total };
    Ok((bytes, total))
}

pub async fn probe_init(client: &reqwest::Client, url: &str) -> Result<InitInfo, String> {
    let (mut buffer, total) = fetch_range(client, url, 0, 128 * 1024 - 1).await?;
    let mut moov = boxes(&buffer).into_iter().find(|item| item.is("moov"));
    if moov.is_none() && total > buffer.len() as u64 {
        let end = total.min(1024 * 1024).saturating_sub(1);
        let (bigger, _) = fetch_range(client, url, 0, end).await?;
        buffer = bigger;
        moov = boxes(&buffer).into_iter().find(|item| item.is("moov"));
    }
    let moov = moov.ok_or_else(|| "No se encontró el segmento de inicialización".to_string())?;
    let index = parse_sidx(&buffer);
    Ok(InitInfo {
        init: buffer.slice(..moov.end),
        index,
    })
}

/// Devuelve el init combinado y el ID asignado a la pista de audio.
pub fn combine_init(video: &[u8], audio: &[u8]) -> Result<(Vec<u8>, u32), String> {
    let v_moov = boxes(video)
        .into_iter()
        .find(|item| item.is("moov"))
        .ok_or_else(|| "Falta el moov del vídeo".to_string())?;
    let a_moov = boxes(audio)
        .into_iter()
        .find(|item| item.is("moov"))
        .ok_or_else(|| "Falta el moov del audio".to_string())?;

    let a_trak =
        child(audio, a_moov.start + a_moov.header, a_moov.end, "trak")
            .ok_or_else(|| "No se pudieron combinar las pistas".to_string())?;
    let a_mvex =
        child(audio, a_moov.start + a_moov.header, a_moov.end, "mvex")
            .ok_or_else(|| "No se pudieron combinar las pistas".to_string())?;
    let a_trex = child(audio, a_mvex.start + a_mvex.header, a_mvex.end, "trex")
        .ok_or_else(|| "No se pudieron combinar las pistas".to_string())?;

    let audio_id: u32 = 2;
    let mut trak = audio[a_trak.start..a_trak.end].to_vec();
    let mut trex = audio[a_trex.start..a_trex.end].to_vec();

    let tkhd = child(&trak, 8, trak.len(), "tkhd")
        .ok_or_else(|| "Falta la cabecera de la pista de audio".to_string())?;
    let version_offset = *trak.get(tkhd.start + 8).unwrap_or(&0);
    let tkhd_offset = 8 + 4 + if version_offset == 1 { 16 } else { 8 };
    write_u32(&mut trak, tkhd.start + tkhd_offset, audio_id);
    write_u32(&mut trex, 12, audio_id);

    let moov = video[v_moov.start..v_moov.end].to_vec();
    let v_children = boxes_range(&moov, 8, moov.len());
    let v_mvex = v_children
        .iter()
        .find(|item| item.is("mvex"))
        .copied()
        .ok_or_else(|| "Falta la tabla de pistas del vídeo".to_string())?;
    let mvhd = v_children.iter().find(|item| item.is("mvhd")).copied();

    let mut out = Vec::with_capacity(moov.len() + trak.len() + trex.len());
    out.extend_from_slice(&moov[..v_mvex.end]);
    out.extend_from_slice(&trex);
    out.extend_from_slice(&moov[v_mvex.end..]);
    out.splice(v_mvex.start..v_mvex.start, trak.iter().copied());

    let mvex_size = (v_mvex.end - v_mvex.start + trex.len()) as u32;
    write_u32(&mut out, v_mvex.start + trak.len(), mvex_size);
    let moov_size = (moov.len() + trak.len() + trex.len()) as u32;
    write_u32(&mut out, 0, moov_size);

    if let Some(mvhd) = mvhd {
        let version = moov.get(mvhd.start + 8).copied().unwrap_or(0);
        let offset = if version == 1 { 120 } else { 104 };
        write_u32(&mut out, mvhd.start + offset, audio_id + 1);
    }

    let ftyp = boxes(video)
        .into_iter()
        .find(|item| item.is("ftyp"))
        .ok_or_else(|| "Falta la cabecera del archivo".to_string())?;
    let mut result = Vec::with_capacity(ftyp.end - ftyp.start + out.len());
    result.extend_from_slice(&video[ftyp.start..ftyp.end]);
    result.extend_from_slice(&out);
    Ok((result, audio_id))
}

#[derive(Clone)]
pub struct Fragment {
    pub offset: u64,
    pub size: u64,
    pub time: f64,
    pub audio: bool,
}

pub fn fragment_list(index: &Sidx, audio: bool) -> Vec<Fragment> {
    let mut list = Vec::with_capacity(index.entries.len());
    let mut time = index.first_time as f64 / index.timescale as f64;
    let mut offset = index.base + index.first_offset;
    for entry in &index.entries {
        list.push(Fragment {
            offset,
            size: entry.size,
            time,
            audio,
        });
        time += entry.duration as f64 / index.timescale as f64;
        offset += entry.size;
    }
    list
}

fn rewrite_fragment(mut buffer: Bytes, audio_id: u32) -> Bytes {
    if let Some(moof) = boxes(&buffer).into_iter().find(|item| item.is("moof")) {
        if let Some(traf) = child(&buffer, moof.start + moof.header, moof.end, "traf") {
            if let Some(tfhd) = child(&buffer, traf.start + traf.header, traf.end, "tfhd") {
                let mut mutable = BytesMut::from(&buffer[..]);
                write_u32(&mut mutable, tfhd.start + 12, audio_id);
                buffer = mutable.freeze();
            }
        }
    }
    buffer
}

async fn write_chunk<W: AsyncWrite + Unpin>(
    writer: &mut W,
    chunk: &[u8],
    received: &mut u64,
    total: u64,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<(), String> {
    writer
        .write_all(chunk)
        .await
        .map_err(|e| format!("No se pudo escribir el archivo: {e}"))?;
    *received += chunk.len() as u64;
    progress(*received, total);
    Ok(())
}

/// Descarga vídeo y audio, los mezcla y los escribe secuencialmente en `writer`.
pub async fn mux_to_writer<W: AsyncWrite + Unpin>(
    client: &reqwest::Client,
    video_url: &str,
    audio_url: &str,
    writer: &mut W,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<u64, String> {
    let (video, audio) = tokio::try_join!(
        probe_init(client, video_url),
        probe_init(client, audio_url)
    )?;
    let (combined, audio_id) = combine_init(&video.init, &audio.init)?;

    let v_fragments = video
        .index
        .as_ref()
        .map(|index| fragment_list(index, false))
        .unwrap_or_default();
    let a_fragments = audio
        .index
        .as_ref()
        .map(|index| fragment_list(index, true))
        .unwrap_or_default();
    if v_fragments.is_empty() || a_fragments.is_empty() {
        return Err("El archivo no tiene índice de fragmentos".to_string());
    }

    let total: u64 = combined.len() as u64
        + v_fragments.iter().map(|f| f.size).sum::<u64>()
        + a_fragments.iter().map(|f| f.size).sum::<u64>();

    let mut received = 0u64;
    write_chunk(writer, &combined, &mut received, total, progress).await?;

    let mut all = v_fragments;
    all.extend(a_fragments);
    all.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));

    for fragment in all {
        let source = if fragment.audio { audio_url } else { video_url };
        let (chunk, _) =
            fetch_range(client, source, fragment.offset, fragment.offset + fragment.size - 1)
                .await?;
        let chunk = if fragment.audio {
            rewrite_fragment(chunk, audio_id)
        } else {
            chunk
        };
        write_chunk(writer, &chunk, &mut received, total, progress).await?;
    }
    writer
        .flush()
        .await
        .map_err(|e| format!("No se pudo cerrar el archivo: {e}"))?;
    Ok(received)
}

/// Copia una pista única (M4A, WebM o vídeo sin audio) al destino.
///
/// Si la conexión se corta a mitad (Googlevideo a veces cierra una de dos
/// descargas simultáneas), se reintenta con `Range: bytes=<recibido>-` y se
/// continúa escribiendo donde se quedó. Máximo dos reintentos.
pub async fn single_to_writer<W: AsyncWrite + Unpin>(
    client: &reqwest::Client,
    url: &str,
    writer: &mut W,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<u64, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("URL de medios inválida: {e}"))?;
    if parsed.scheme() != "https" || !allowed_media_host(parsed.host_str().unwrap_or("")) {
        return Err("Host de medios no permitido".to_string());
    }

    let mut total = 0u64;
    let mut received = 0u64;
    let mut attempt = 0u32;

    loop {
        let mut request = client
            .get(parsed.as_str())
            .header(reqwest::header::USER_AGENT, crate::media::UA);
        if received > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={received}-"));
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("No se pudo contactar con el servidor de medios: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        if received > 0 && status != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err("El servidor no permitió reanudar la descarga".to_string());
        }
        if total == 0 {
            total = response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(|length| length + received)
                .unwrap_or(0);
        }

        let mut stream = response.bytes_stream();
        let mut retry = false;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => {
                    write_chunk(writer, &chunk, &mut received, total, progress).await?
                }
                Err(error) => {
                    if attempt >= 2 || received == 0 {
                        return Err(format!("Error leyendo el servidor de medios: {error}"));
                    }
                    attempt += 1;
                    retry = true;
                    break;
                }
            }
        }
        if retry {
            tokio::time::sleep(Duration::from_millis(400)).await;
            continue;
        }
        writer
            .flush()
            .await
            .map_err(|e| format!("No se pudo cerrar el archivo: {e}"))?;
        return Ok(received);
    }
}
