# An experiment: tells NVDA that Ladybird's page is a web document, and its elements are web elements.
import appModuleHandler
import controlTypes
from logHandler import log
from NVDAObjects.UIA import UIA, web


class Page(web.UIAWeb):
    treeInterceptorClass = web.UIAWebTreeInterceptor

    def _get_shouldCreateTreeInterceptor(self):
        return True


class AppModule(appModuleHandler.AppModule):
    def chooseNVDAObjectOverlayClasses(self, obj, clsList):
        # The browser's own controls are widgets with class names of their own.
        if not isinstance(obj, UIA) or obj.UIAElement.cachedClassName != "QObject":
            return
        if obj.role == controlTypes.Role.DOCUMENT:
            log.info("Trial: taking the document for a web page, text pattern: %r" % obj.UIATextPattern)
            clsList.insert(0, Page)
        else:
            clsList.insert(0, web.UIAWeb)
