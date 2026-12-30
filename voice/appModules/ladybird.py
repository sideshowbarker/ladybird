import appModuleHandler
import controlTypes
from logHandler import log
from NVDAObjects.UIA import UIA, web


class Page(web.UIAWeb):
    treeInterceptorClass = web.UIAWebTreeInterceptor
    shouldCreateTreeInterceptor = True


class AppModule(appModuleHandler.AppModule):
    def chooseNVDAObjectOverlayClasses(self, obj, clsList):
        if not isinstance(obj, UIA) or obj.UIAFrameworkId != "Ladybird":
            return
        if obj.role == controlTypes.Role.DOCUMENT and obj.UIATextPattern:
            log.info("Trial: web document %s", obj.UIAAutomationId)
            clsList[:] = [Page]
        elif UIA in clsList:
            clsList[clsList.index(UIA)] = web.UIAWeb
