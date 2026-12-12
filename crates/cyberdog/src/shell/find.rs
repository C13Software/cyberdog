//! Browser-owned find-in-page; works with website JavaScript disabled too.
pub(crate) fn script(query: &str, direction: i32, clear: bool) -> String {
    format!(
        "({FIND})({},{direction},{clear})",
        serde_json::to_string(query).unwrap()
    )
}
const FIND: &str = r#"(query,direction,clear)=>{
    const old=window.__cyberdogFind,selection=getSelection();
    if(clear||!query.trim()){
        if(old?.range&&selection.rangeCount){
            const current=selection.getRangeAt(0);
            if(current.compareBoundaryPoints(0,old.range)===0&&current.compareBoundaryPoints(2,old.range)===0)selection.removeAllRanges();
        }
        delete window.__cyberdogFind;
        return JSON.stringify({index:0,total:0,truncated:false});
    }
    const runs=[],walker=document.createTreeWalker(document.body||document.documentElement,NodeFilter.SHOW_TEXT);
    const parents=new WeakMap();let text='',lastBlock=null,node,visited=0,truncated=false;
    function info(element){
        if(!element)return {visible:false,block:null};
        if(parents.has(element))return parents.get(element);
        const style=getComputedStyle(element),parent=element.parentElement;
        const blocked=/^(SCRIPT|STYLE|NOSCRIPT|TEXTAREA|SELECT|OPTION)$/.test(element.tagName)||element.hidden||style.display==='none'||style.visibility==='hidden'||style.visibility==='collapse';
        const outer=parent?info(parent):{visible:true,block:null};
        const data={visible:!blocked&&outer.visible,block:style.display==='inline'||style.display==='contents'?outer.block:element};
        parents.set(element,data);return data;
    }
    while((node=walker.nextNode())){
        if(++visited>100000||text.length>2000000){truncated=true;break;}
        const meta=info(node.parentElement);if(!meta.visible||!node.data)continue;
        if(lastBlock&&meta.block!==lastBlock)text+='\n';lastBlock=meta.block;
        runs.push({node,start:text.length,end:text.length+node.data.length});text+=node.data;
    }
    const escape=value=>value.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
    const pattern=query.trim().split(/\s+/).map(escape).join('\\s+');
    const regex=new RegExp(pattern,'giu'),matches=[];let match;
    while((match=regex.exec(text))){matches.push([match.index,match.index+match[0].length]);if(matches.length>=5000){truncated=true;break;}}
    if(!matches.length){
        if(old?.range)selection.removeAllRanges();
        window.__cyberdogFind={query,index:0};return JSON.stringify({index:0,total:0,truncated});
    }
    const index=old?.query===query?(old.index+direction+matches.length)%matches.length:(direction<0?matches.length-1:0);
    const [start,end]=matches[index];
    const first=runs.find(run=>run.end>start),last=runs.find(run=>run.end>=end);
    const range=document.createRange();range.setStart(first.node,start-first.start);range.setEnd(last.node,end-last.start);
    selection.removeAllRanges();selection.addRange(range);
    first.node.parentElement.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});
    window.__cyberdogFind={query,index,range};
    return JSON.stringify({index:index+1,total:matches.length,truncated});
}"#;
