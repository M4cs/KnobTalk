import ctypes as c
import logging
from xml.sax.saxutils import escape

APP_ID = "KnobTalk.Desktop.Dictation"


def identify():
    hr = c.windll.shell32.SetCurrentProcessExplicitAppUserModelID(APP_ID)
    if hr:
        logging.warning("Application ID failed: %s", hr)


def notify(message, title):
    try:
        from winrt.windows.data.xml.dom import XmlDocument
        from winrt.windows.ui.notifications import (
            ToastNotification,
            ToastNotificationManager,
        )

        doc = XmlDocument()
        doc.load_xml(
            '<toast duration="short"><visual><binding template="ToastGeneric"><text>'
            + escape(title)
            + "</text><text>"
            + escape(message)
            + '</text></binding></visual><audio silent="true"/></toast>'
        )
        toast = ToastNotification(doc)
        toast.tag = "knobtalk"
        ToastNotificationManager.create_toast_notifier(APP_ID).show(toast)
    except Exception:
        logging.exception("Notification failed")
