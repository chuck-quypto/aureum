export const profileText=JSON.stringify({isError:false,structuredContent:{institutions:[{accounts:[
  {account_id:'synthetic-bank',name:'Synthetic checking',type:'depository',subtype:'checking'},
  {account_id:'synthetic-card',name:'Synthetic card',type:'credit',subtype:'credit card'},
]}]}});
export function queryPage(cursor,next,account,transaction,raw,normalized) {
  return {
    requestText:JSON.stringify({path:'/Finances/synthetic-query-tool/query',args:{queries:[{query_type:'transactions',account_id:{op:'in',val:['synthetic-bank','synthetic-card']},date:{op:'between',val:['2026-10-01','2026-10-31']},cursor,limit:1}]}}),
    responseText:`{"results":[{"index":0,"query_type":"transactions","is_error":false,"result":{"items":[{"account_id":"${account}","transaction_id":"${transaction}","date":"2026-10-02","name":"Synthetic raw source <img src=x>","merchant_name":"Synthetic display name","amount":${raw},"normalized_amount":${normalized},"iso_currency_code":"USD","pending":true}],"next_cursor":${JSON.stringify(next)},"has_more":${next!==null},"amount_summary":{"scope":"returned_rows","amount_basis":"normalized_amount","row_count":1,"complete_amount_data":true,"unaggregated_row_count":0,"currencies":[{"row_count":1,"iso_currency_code":"USD","unofficial_currency_code":null}]},"coverage":{"version":"v1","dataset":"transactions","availability":"ready","state":"full_history","freshness":"unknown","is_complete_for_query":true,"selected_pipeline":"synthetic-native","warning_codes":[]}}}]}`,
  };
}
export const pages=[queryPage(null,'synthetic-cursor','synthetic-bank','one','-9007199254740993.01','9007199254740993.01'),queryPage('synthetic-cursor',null,'synthetic-card','two','19.99','-19.99')];
export const options={batchId:'synthetic-native-query',collectedAt:'2026-10-27T15:00:00Z'};
export const selection={conversationId:'synthetic-conversation',userMessageId:'synthetic-user',accountIds:['synthetic-bank','synthetic-card'],requested:{start:'2026-10-01',end:'2026-10-31'}};
export function conversation() {
  const metadata={turn_exchange_id:'synthetic-turn'};
  return {conversation_id:selection.conversationId,page_info:{has_previous_page:false,has_next_page:false},messages:[
    {id:selection.userMessageId,author:{role:'user'},metadata},
    ...pages.flatMap((p,i)=>[
      {id:'call-'+i,author:{role:'assistant'},recipient:'api_tool.call_tool',status:'finished_successfully',metadata,content:{content_type:'code',text:p.requestText}},
      {id:'result-'+i,author:{role:'tool',name:'api_tool.call_tool'},status:'finished_successfully',metadata:{...metadata,parent_id:'call-'+i},content:{content_type:'code',text:p.responseText}},
    ]),
    {id:'synthetic-finished',author:{role:'assistant'},status:'finished_successfully',end_turn:true,metadata},
  ]};
}
