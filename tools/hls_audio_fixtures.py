#!/usr/bin/env python3
"""Generate deterministic external-producer audio fixtures; never used by the daemon."""
import hashlib, json, pathlib, subprocess
ROOT=pathlib.Path(__file__).resolve().parents[1]
OUT=ROOT/'fixtures/hls-audio'
def syncsafe(n):return bytes([(n>>21)&127,(n>>14)&127,(n>>7)&127,n&127])
def timestamp(ticks):
    payload=b'com.apple.streaming.transportStreamTimestamp\0'+ticks.to_bytes(8,'big')
    frame=b'PRIV'+syncsafe(len(payload))+b'\0\0'+payload
    return b'ID3\4\0\0'+syncsafe(len(frame))+frame

def main():
    OUT.mkdir(exist_ok=True); commands=[]
    base=['ffmpeg','-y','-hide_banner','-loglevel','error','-f','lavfi','-i','sine=frequency=440:sample_rate=48000:duration=6','-ac','2']
    for codec in ['aac','flac']:
        args=['-c:a',codec]+(['-b:a','96k'] if codec=='aac' else ['-strict','-2'])
        for old in OUT.glob(f'{codec}-*.m4s'):old.unlink()
        media_base=[value.replace('duration=6','duration=5.8') if codec=='flac' else value for value in base]
        cmd=media_base+args+['-f','hls','-hls_segment_type','fmp4','-hls_time','2','-hls_list_size','0','-hls_fmp4_init_filename',f'{codec}-init.mp4','-hls_segment_filename',str(OUT/f'{codec}-%d.m4s'),str(OUT/f'{codec}.m3u8')]
        subprocess.run(cmd,check=True);commands.append(cmd)
    for codec,encoder,ext,mux in [('aac','aac','aac','adts'),('mp3','libmp3lame','mp3','mp3')]:
        for old in OUT.glob(f'packed-{codec}-*.{ext}'):old.unlink()
        packed_base=[value.replace('duration=6','duration=5.8') for value in base]
        cmd=packed_base+['-c:a',encoder,'-b:a','96k','-f','segment','-segment_time','2','-segment_format',mux,str(OUT/f'packed-{codec}-%d.{ext}')]
        subprocess.run(cmd,check=True);commands.append(cmd)
        clock=0
        for file in sorted(OUT.glob(f'packed-{codec}-*.{ext}')):
            data=file.read_bytes()
            packets=json.loads(subprocess.check_output(['ffprobe','-v','error','-show_packets','-select_streams','a','-of','json',str(file)]))['packets']
            duration=sum(float(p.get('duration_time', (1024 if codec=='aac' else 1152)/48000)) for p in packets)
            file.write_bytes(timestamp(round(clock*90000))+data);clock+=duration
    files={p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in OUT.iterdir() if p.suffix in ('.mp4','.m4s','.aac','.mp3','.m3u8')}
    (OUT/'provenance.json').write_text(json.dumps({'purpose':'FFmpeg-generated external producer fixtures; packed segments are prefixed with a producer-generated RFC 8216 ID3 PRIV timestamp, without rewriting the encoded frames.','ffmpeg':subprocess.check_output(['ffmpeg','-version'],text=True).splitlines()[0],'commands':[[arg.replace(str(ROOT)+'/','') for arg in cmd] for cmd in commands],'sha256':files},indent=2)+'\n')
if __name__=='__main__':main()
