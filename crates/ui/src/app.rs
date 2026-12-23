use crate::bindings::*;
use windows_core::{HSTRING, Ref, Result, implement};

#[implement(IApplicationOverrides, IXamlMetadataProvider, Compose = true)]
struct App {
    provider: XamlControlsXamlMetaDataProvider,
    launched: fn(),
}

pub(crate) fn compose(launched: fn()) -> Result<Application> {
    Application::compose(App { provider: XamlControlsXamlMetaDataProvider::new()?, launched })
}

impl IApplicationOverrides_Impl for App_Impl {
    fn OnLaunched(&self, _: Ref<LaunchActivatedEventArgs>) -> Result<()> {
        (self.launched)();
        Ok(())
    }
}

impl IXamlMetadataProvider_Impl for App_Impl {
    fn GetXamlType(&self, r#type: &TypeName) -> Result<IXamlType> {
        self.provider.GetXamlType(r#type)
    }

    fn GetXamlTypeByFullName(&self, name: &HSTRING) -> Result<IXamlType> {
        self.provider.GetXamlTypeByFullName(&name.to_string_lossy())
    }

    fn GetXmlnsDefinitions(&self) -> Result<windows_core::Array<XmlnsDefinition>> {
        self.provider.GetXmlnsDefinitions()
    }
}
