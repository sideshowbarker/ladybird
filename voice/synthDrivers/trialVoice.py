# A voice that plays nothing. NVDA hears back that each utterance has been spoken, which Say All needs to go on.
import queue
import threading
from collections import OrderedDict

import synthDriverHandler
from speech.commands import IndexCommand
from synthDriverHandler import VoiceInfo, synthDoneSpeaking, synthIndexReached


class SynthDriver(synthDriverHandler.SynthDriver):
    name = "trialVoice"
    description = "Voice without sound"
    supportedSettings = frozenset()
    supportedCommands = frozenset([IndexCommand])
    supportedNotifications = frozenset([synthIndexReached, synthDoneSpeaking])

    @classmethod
    def check(cls):
        return True

    def __init__(self):
        super().__init__()
        self._generation = 0
        self._utterances = queue.Queue()
        self._stopping = threading.Event()
        threading.Thread(target=self._run, daemon=True).start()

    def terminate(self):
        self._stopping.set()
        self._utterances.put(None)

    def speak(self, speechSequence):
        indexes = [item.index for item in speechSequence if isinstance(item, IndexCommand)]
        self._utterances.put((self._generation, indexes))

    def cancel(self):
        self._generation += 1

    def _run(self):
        while (utterance := self._utterances.get()) is not None:
            generation, indexes = utterance
            self._stopping.wait(0.05)
            for index in indexes:
                if generation == self._generation:
                    synthIndexReached.notify(synth=self, index=index)
            if generation == self._generation:
                synthDoneSpeaking.notify(synth=self)

    def _getAvailableVoices(self):
        return OrderedDict(quiet=VoiceInfo("quiet", "Quiet", "en"))

    def _get_voice(self):
        return "quiet"
