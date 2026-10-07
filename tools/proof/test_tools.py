import importlib.util
import pathlib
import asyncio
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("compat", HERE / "compat.py")
compat = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compat)

class ToolsTests(unittest.TestCase):
    def test_chunked_capture_removes_only_transport_framing(self):
        data = b"PUT /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n4\r\na\x00bc\r\n3;flag=1\r\nxyz\r\n0\r\n\r\n"
        self.assertEqual(compat.body(data), b"a\x00bcxyz")
    def test_incomplete_chunk_is_not_presented_as_accepted_bytes(self):
        self.assertEqual(compat.body(b"PUT /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nshort"), b"")
    def test_raw_body_keeps_encoded_bytes(self):
        self.assertEqual(compat.body(b"SOURCE /x HTTP/1.0\r\n\r\n\x00\xffx"), b"\x00\xffx")


class ProducerBarrierTests(unittest.IsolatedAsyncioTestCase):
    async def test_delayed_final_chunk_cannot_escape_delivery_check(self):
        spec = importlib.util.spec_from_file_location("proof_load", HERE / "load.py")
        load = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(load)
        sent, received = [0], [0]
        async def final_chunk():
            await asyncio.sleep(0.01)
            sent[0] += 1024
            await asyncio.sleep(0.01)
            received[0] += 1024
        producer = asyncio.create_task(final_chunk())
        try:
            await load.finish_production([producer], received, sent, 1)
            self.assertEqual(sent, [1024])
            self.assertEqual(received, sent)
            self.assertTrue(producer.done())
        finally:
            producer.cancel()
            await asyncio.gather(producer, return_exceptions=True)

if __name__ == "__main__":
    unittest.main()
