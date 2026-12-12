//! Trusted form plumbing for script-free documents. Website scripts stay off.
//! Servo's navigation delegate exposes a URL but not a POST body, so capture
//! the native successful controls before routing the submission to the core.

use cyberdog_core::FormSubmission;
use servo::JSValue;

pub(crate) fn install(source_url: &str, presentation_url: &str) -> String {
    format!(
        "({INSTALL})({}, {})",
        serde_json::to_string(source_url).unwrap(),
        serde_json::to_string(presentation_url).unwrap()
    )
}

pub(crate) const TAKE: &str = "(() => {const state=window.__cyberdogForms;if(!state || state.installed!==true)return null;const value=state.pending;state.pending=null;return value;})()";

pub(crate) fn submission(value: JSValue) -> Result<(FormSubmission, bool), String> {
    let JSValue::Object(mut fields) = value else {
        return Err("Form submission was no longer available".into());
    };
    if let Some(JSValue::String(error)) = fields.remove("error") {
        return Err(error);
    }
    let mut text = |key| match fields.remove(key) {
        Some(JSValue::String(value)) => Ok(value),
        _ => Err(format!("Invalid form {key}")),
    };
    let form = FormSubmission {
        url: text("url")?,
        method: text("method")?,
        content_type: text("contentType")?,
        body: text("body")?,
    };
    form.validate().map_err(|error| error.to_string())?;
    let new_tab = matches!(fields.remove("newTab"), Some(JSValue::Boolean(true)));
    Ok((form, new_tab))
}

const INSTALL: &str = r#"(sourceUrl,presentationUrl) => {
    if(location.href.split('#')[0]!==presentationUrl.split('#')[0])return;
    if(Object.getOwnPropertyDescriptor(window,'__cyberdogForms')?.value?.installed===true)return;
    const state={installed:true,pending:null};
    Object.defineProperty(window,'__cyberdogForms',{value:state});
    const normalize=value=>String(value).replace(/\r\n|\r|\n/g,'\r\n');
    const override=(submitter,form,name)=>submitter?.hasAttribute('form'+name)?submitter.getAttribute('form'+name):form.getAttribute(name);
    document.addEventListener('submit',event=>{
        const form=event.target;
        if(!(form instanceof HTMLFormElement))return;
        const submitter=event.submitter;
        const rawMethod=(override(submitter,form,'method')||'get').toLowerCase();
        if(rawMethod==='dialog')return;
        event.preventDefault();
        try {
            const method=rawMethod==='post'?'POST':'GET';
            const rawAction=override(submitter,form,'action');
            const action=new URL(rawAction?rawAction:sourceUrl,document.baseURI);
            if(!['http:','https:'].includes(action.protocol))throw new Error('Forms require an HTTP or HTTPS action');
            const data=new FormData(form,submitter);
            const entries=Array.from(data.entries());
            let contentType=(override(submitter,form,'enctype')||'application/x-www-form-urlencoded').toLowerCase();
            let body='';
            if(method==='GET'||!['text/plain','multipart/form-data'].includes(contentType)){
                const encoded=new URLSearchParams();
                for(const [name,value] of entries)encoded.append(normalize(name),normalize(typeof value==='string'?value:value.name));
                body=encoded.toString();
                contentType='application/x-www-form-urlencoded';
                if(method==='GET'){action.search=body;body='';}
            } else if(contentType==='text/plain'){
                body=entries.map(([name,value])=>normalize(name)+'='+normalize(typeof value==='string'?value:value.name)+'\r\n').join('');
            } else {
                const boundary='cyberdog-'+Date.now().toString(16)+'-'+Math.random().toString(16).slice(2);
                const quoted=value=>normalize(value).replace(/\r/g,'%0D').replace(/\n/g,'%0A').replace(/"/g,'%22');
                for(const [name,value] of entries){
                    if(typeof value!=='string'&&value.size>0)throw new Error('File uploads are not yet supported in script-free pages');
                    body+='--'+boundary+'\r\nContent-Disposition: form-data; name="'+quoted(name)+'"';
                    if(typeof value!=='string')body+='; filename="'+quoted(value.name)+'"\r\nContent-Type: application/octet-stream';
                    body+='\r\n\r\n'+(typeof value==='string'?normalize(value):'')+'\r\n';
                }
                body+='--'+boundary+'--\r\n';
                contentType='multipart/form-data; boundary='+boundary;
            }
            if(body.length>8*1024*1024)throw new Error('Form data exceeds the 8 MiB limit');
            state.pending={url:action.href,method,body,contentType,newTab:(override(submitter,form,'target')||'').toLowerCase()==='_blank'};
        }catch(error){state.pending={error:String(error.message||error)};}
        location.href='cdform://submit';
    },true);
}"#;
