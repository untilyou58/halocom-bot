import React from 'react';
import {AbsoluteFill, Audio, OffthreadVideo, Sequence, staticFile, useCurrentFrame, interpolate} from 'remotion';

type Piece = {take: string; start: number; dur: number; scale: number | null};
type Word = {w: string; s: number; e: number};
type Chunk = {start: number; end: number; words: Word[]};
export type EditProps = {pieces: Piece[]; chunks: Chunk[]; hook: string; cta: string; total: number};

const FPS = 30;
const font = `@font-face{font-family:'BVP';src:url(${staticFile('BeVietnamPro-ExtraBold.ttf')});}`;

const Captions: React.FC<{chunks: Chunk[]}> = ({chunks}) => {
  const t = useCurrentFrame() / FPS;
  const c = chunks.find((x) => t >= x.start && t < x.end);
  if (!c) return null;
  // karaoke: words already spoken turn yellow, the current word pops slightly
  return (
    <div style={{position: 'absolute', left: 110, right: 170, bottom: 580, textAlign: 'center',
      fontFamily: 'BVP', fontSize: 78, lineHeight: 1.15, WebkitTextStroke: '12px black', paintOrder: 'stroke fill'}}>
      {c.words.map((w, i) => {
        const on = t >= w.s;
        const cur = on && t < w.e;
        return (
          <span key={i} style={{color: on ? '#FFE600' : 'white', display: 'inline-block', margin: '0 10px',
            transform: cur ? 'scale(1.08)' : 'none'}}>{w.w}</span>
        );
      })}
    </div>
  );
};

export const Edit: React.FC<EditProps> = ({pieces, chunks, hook, cta, total}) => {
  const frame = useCurrentFrame();
  let from = 0;
  const totalFrames = Math.round(total * FPS);
  const seqs = pieces.map((p, i) => {
    const d = Math.round(p.dur * FPS);
    const el = (
      <Sequence key={i} from={from} durationInFrames={i === pieces.length - 1 ? d + 2 * FPS : d}>
        <OffthreadVideo muted src={staticFile(`norm/${p.take}.mp4`)} startFrom={Math.round(p.start * FPS)}
          style={{width: '100%', height: '100%', objectFit: 'cover', transform: `scale(${p.scale || 1})`}} />
      </Sequence>
    );
    from += d;
    return el;
  });
  const hookOpacity = interpolate(frame, [0, 4, 80, 90], [0, 1, 1, 0], {extrapolateRight: 'clamp'});
  return (
    <AbsoluteFill style={{background: 'black'}}>
      <style>{font}</style>
      {seqs}
      <Audio src={staticFile('final_audio.wav')} />
      <Captions chunks={chunks} />
      {frame < 90 ? (
        <div style={{position: 'absolute', top: 300, left: 110, right: 170, textAlign: 'center', opacity: hookOpacity}}>
          <span style={{fontFamily: 'BVP', fontSize: 92, color: 'white', background: '#DC1E4B', padding: '8px 24px',
            lineHeight: 1.3, boxDecorationBreak: 'clone', WebkitBoxDecorationBreak: 'clone'}}>{hook}</span>
        </div>
      ) : null}
      {frame >= totalFrames ? (
        <AbsoluteFill style={{justifyContent: 'center', alignItems: 'center', background: 'rgba(0,0,0,0.35)'}}>
          <div style={{fontFamily: 'BVP', fontSize: 76, color: 'white', textAlign: 'center', padding: '0 170px 0 110px',
            WebkitTextStroke: '10px black', paintOrder: 'stroke fill'}}>{cta}</div>
        </AbsoluteFill>
      ) : null}
    </AbsoluteFill>
  );
};
