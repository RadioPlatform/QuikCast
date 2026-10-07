"""Tests for evidence interpretation, not a production streaming implementation."""
import unittest

from capture import icy_blocks, parsed_response


class InterpretationTests(unittest.TestCase):
    def test_interim_and_final_status(self):
        parsed = parsed_response(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\nServer: Icecast\r\n\r\n")
        self.assertEqual(parsed["statuses"], ["HTTP/1.1 100 Continue", "HTTP/1.0 200 OK"])
        self.assertEqual(parsed["status"], "HTTP/1.0 200 OK")
        self.assertEqual(parsed["headers"]["server"], "Icecast")

    def test_only_interim(self):
        self.assertEqual(parsed_response(b"HTTP/1.1 100 Continue\r\n\r\n")["status"], "HTTP/1.1 100 Continue")

    def test_icy_empty_and_padded(self):
        raw = b"HTTP/1.0 200 OK\r\nicy-metaint: 4\r\n\r\nabcd\0efgh\x01" + b"title" + b"\0" * 11
        blocks = icy_blocks(raw)
        self.assertEqual([block["length_units"] for block in blocks], [0, 1])
        self.assertEqual(blocks[1]["text"], "title")

    def test_incomplete_metadata_not_invented(self):
        raw = b"HTTP/1.0 200 OK\r\nicy-metaint: 4\r\n\r\nabcd\x01tiny"
        self.assertEqual(icy_blocks(raw), [])

    def test_audio_without_metadata_interval(self):
        self.assertEqual(icy_blocks(b"HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\nabc"), [])


if __name__ == "__main__":
    unittest.main()
