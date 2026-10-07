set("log.file", false)
set("log.stdout", true)
output.icecast(%mp3(bitrate=128), host="127.0.0.1", port=8080, password="reference-source-only", mount="/liquidsoap.mp3", name="Liquidsoap proof", mksafe(single("/tone.mp3")))
