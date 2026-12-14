"""Create a deterministic, continuous 440 Hz reference with 880 Hz markers at 2s."""
import array
import math
from pathlib import Path
import sys
import wave

rate = 44100
period = 2 * rate
pulse = rate // 4
base = [math.sin(2*math.pi*440*i/rate)*1024 for i in range(period)]
marker = [math.sin(2*math.pi*880*i/rate)*2048 for i in range(pulse)]
quiet = array.array("h", [round(x) for x in base])
marked = array.array("h", [round(x + (marker[i] if i < pulse else 0)) for i,x in enumerate(base)])
if sys.byteorder != "little":
    quiet.byteswap()
    marked.byteswap()
with wave.open(str(Path(sys.argv[1])), "wb") as out:
    out.setparams((1,2,rate,0,"NONE","not compressed"))
    out.writeframes(quiet.tobytes())
    for _ in range(34):
        out.writeframes(marked.tobytes())
