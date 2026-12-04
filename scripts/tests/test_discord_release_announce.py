import importlib.util
import io
import json
from pathlib import Path
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

spec = importlib.util.spec_from_file_location(
    'discord_release', Path(__file__).parents[1] / 'discord-release-announce.py'
)
discord = importlib.util.module_from_spec(spec)
spec.loader.exec_module(discord)


class DeliveryTests(unittest.TestCase):
    def deliver(self, body):
        response = io.BytesIO(body)
        response.status = 200
        with patch.object(discord.urllib.request, 'urlopen', return_value=response) as send:
            result = discord.post('https://discord.invalid/api/webhooks/test?thread_id=42&wait=false',
                                  {'embeds': []}, 'v1.1.34', 'notes')
            query = parse_qs(urlsplit(send.call_args.args[0].full_url).query)
            self.assertEqual(query, {'thread_id': ['42'], 'wait': ['true']})
            return result

    def test_persisted_message_receipt(self):
        self.assertEqual(self.deliver(json.dumps({'id': '123', 'channel_id': '456'}).encode()), 0)

    def test_empty_acceptance_is_not_delivery(self):
        self.assertEqual(self.deliver(b''), 2)

    def test_missing_message_id_is_not_delivery(self):
        self.assertEqual(self.deliver(b'{}'), 2)


if __name__ == '__main__':
    unittest.main()
